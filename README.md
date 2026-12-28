![Screenshot](image.png)

# El-Terminal

Lightweight borderless terminal emulator for Linux (GTK4 + VTE), with optional OpenAI-compatible Ask AI.

## Features

**Window & chrome**
- Undecorated window with rounded translucent chrome (no OS titlebar)
- Compositor backdrop blur when available (`ext-background-effect-v1`, or KWin blur)
- Drag the window by grabbing empty space on the top bar
- Pill-shaped tabs with accent status dots
- Double-click a tab (or menu → Tab → Rename Tab…) to name it; the name is kept with the session. Clear the name to go back to the terminal's title

**Terminal**
- Multi-tab sessions (each pane has its own PTY / `$SHELL`)
- Reorder tabs by dragging them, or with `Ctrl+Shift+PageUp` / `PageDown`
- Reopen Closed Tab (`Ctrl+Shift+Z`): brings back the last closed tab, up to 20 of them, with its place, name, splits and folders. Its shells start fresh
- Split panes within a tab (resizable; nestable)
- Maximize a pane (`Ctrl+Shift+M`): the focused pane fills the tab while the others keep running; press it again, or click **Pane maximized** in the title bar, to bring them back. Splitting or moving to another pane also ends it. The button turns amber when a long command finishes, or the bell rings, in a hidden pane
- Launch profiles (**Settings → Profiles**): a named tab of one or more panes, each with a folder and a command, such as an SSH login or a dev server next to its log. Panes go side by side, stacked, or in a grid of two rows. Open one from the command palette, the menu, its own shortcut, or with `el-terminal --profile NAME`. Commands are typed at the prompt, so they are in the shell's history and a prompt is left when they end
- Broadcast input (`Ctrl+Shift+B`): what you type or paste in one pane goes to every pane in the tab, e.g. to run the same commands on several servers. The panes get an amber frame, and a **Broadcasting** button in the title bar turns it off
- Quick select (`Ctrl+Shift+Space`): letter labels over the URLs, file paths, git hashes and IP addresses on screen; type one to copy it, or type it in capitals to paste it at the prompt
- Command palette (`Ctrl+Shift+P`): search every action by name and see its shortcut
- Saved commands (**Settings → Saved Commands**): give a command a name and pick it in the command palette. To save one you ran, right-click it and choose **Save Command…**, or use **Save Last Command** in the command palette; selected text on one line is saved instead if there is any. `{host}` is a blank to fill in and `{port=22}` one that starts with a value. The palette puts the result at the prompt without running it; the shell's own braces (`${VAR}`, `{a,b}`, `{1..3}`) are left alone
- Idle panes don't wake the CPU: nothing polls while the shell sits at a prompt
- Scrollback search (`Ctrl+Shift+F`): live, case-sensitive or not, plain text or regex; floats over the terminal so it never resizes it
- Find in all tabs (`Ctrl+Shift+H`): one search over the scrollback of every pane in the window; pick a line to go to its tab and pane, with the scrollback search on that match
- Copy mode (`Ctrl+Shift+X`): move a cursor through the scrollback with the keyboard (`h` `j` `k` `l` or arrows, `w` `b` `e`, `0` `^` `$`, `gg` `G`, `H` `M` `L`, `Ctrl+U`/`D` half a page, `Ctrl+B`/`F` or PgUp/PgDn a page), select with `v` (or whole lines with `V`), and copy with `y` or Enter. With nothing selected, `y` copies the cursor's line. `Esc` or `q` leaves
- Saved Commands panel (title bar **Saved** or `Ctrl+Shift+S`, hidden until you open it): filter the list and **Run**, **Insert** (put at the prompt), edit or delete a command, with **Undo** after a delete; **+** adds one. **Run** replaces anything half typed at the prompt; in a full-screen program such as vim or tmux it only inserts. It shares its place with the Ask panel, so opening one closes the other
- Right-click context menu, in groups: Copy, Paste, Select All, Copy Mode, Find; Copy Command Output, Save Command, Explain with Ask (for the command you right-clicked); Split Right/Down, Maximize Pane, Broadcast Input, Close Pane, Focus Pane; New Tab, Tab (previous, next, rename, reopen, close)
- Per-pane zoom with `Ctrl+=` / `Ctrl+-` / `Ctrl+0` or Ctrl+scroll (the font size setting stays the base size)
- Drop files or folders on a pane to paste their paths, quoted for the shell
- Paste protection: pasting several lines, `sudo`, or hidden characters shows the text first and asks, whether you paste with the keyboard, the middle mouse button or by dropping text. Full-screen programs such as vim are left alone. **Settings → Terminal → Ask before risky pastes** turns it off
- A thin line above each prompt separates one command and its output from the next (**Settings → Terminal**). In zsh it gets a blank row to itself, and goes above the first line of a two-line prompt; in other shells it does too if your prompt starts with a blank line
- Command time and result: that line shows how long the command took (from one second), and turns red with the exit status if it failed. **Go to Previous Failed Command** and **Explain Last Failed Command** are in the command palette. New bash, zsh and fish panes load a small hook for this, kept in `~/.cache/el-terminal/shell/`; your shell's files aren't changed. Other shells show the time only, and commands inside an SSH session aren't reported
- The first window opens with a short list of your current shortcuts beside the logo, under the restored output if there is any (**Settings → Terminal → Startup** turns it off). `el-terminal --shortcuts` prints it in any terminal
- Jump between earlier commands in the scrollback with `Ctrl+Shift+↑` / `↓`. Each line you press Enter on at the shell prompt is remembered, so this works in any shell without setup; lines typed inside programs like vim or ssh aren't marked

**Settings** (`Ctrl+Shift+,` or menu → Settings…)
- Theme presets: Glass Dark, Nord, Solarized Dark, Light and many base16 themes
- **Appearance → Follow light and dark mode** (off by default): uses a second theme while the desktop is in light mode, switching by itself. It asks the desktop portal, so it works on GNOME, KDE, and niri or Sway with a portal that has the setting
- **Appearance → Terminal colors / Window colors**: change any of the theme's colors (terminal text and background, the 16-color palette, interface text, accent, links, warnings, errors, window background). Changes preview live and are kept with your settings; **Reset Colors to Theme** goes back, and choosing another theme starts over from its colors
- **Custom themes**: put a JSON file in `~/.config/el-terminal/themes/`, starting from a copy of one in [`themes/`](themes). `pane_separator` and `prompt_separator` color the line between panes and the line between commands; without them, both are a shade of `fg_primary`
- **Keyboard**: change the shortcut of any window action. Click a shortcut and press the new keys (they must include Ctrl, Alt or Super); Backspace turns it off, Escape cancels. A key already in use moves to the new action, and the page says which one lost it. The command palette and menus show your keys. Zoom and prompt jumps stay fixed
- Font family and size
- OpenAI-compatible LLM: endpoint, API key, model
- In-shell Ask prefix (default `??`)
- Opt-in **Share terminal context with Ask AI** (off by default)
- **Startup → Restore tabs and splits from last session** (on by default): closing a window saves its tabs, splits, divider positions, focused pane and each shell's folder to `~/.config/el-terminal/session.json`; the next start reopens them. Only the first window restores (others start fresh), and launches with `--command`, `--working-directory` or `--profile` never restore. Running programs (and profile commands) are not restarted, only shells in the same folders.
- **Startup → Restore output and Ask chat** (on by default): each pane also gets back what it showed (up to 2,000 lines, as plain text) above a dim *restored from last session* line (for a pane with vim or less open, what was there before it), and the Ask panel gets its conversation back, ready for follow-ups. Both are kept in `~/.local/state/el-terminal/scrollback/`, readable only by you, from closing the window until the next start, which deletes it; turning the setting off deletes it too
- **Notifications → Notify when a long command finishes in another tab** (on by default, after 10 s): when a command ends in a tab you're not looking at, its tab gets a highlighted dot; if the window is in the background you also get a desktop notification with the command, how long it took and the tab. Detection follows the shell's foreground process, so it works in any shell without setup; jobs suspended with Ctrl+Z don't count.
- **Notifications → Notify when a program rings the bell in another tab** (on by default): a bell in a tab you're not looking at marks it the same way, with a desktop notification if the window is in the background (at most one every 3 s per tab)
- Clicking a desktop notification raises the window and switches to its tab
- **Clipboard → Programs copying**: whether programs may set the clipboard with OSC 52 (Codex, vim, tmux over SSH): *Ask each time* (default), *Always allow*, or *Never allow*. The prompt shows which tab is asking and a preview of the text, and offers *Always Allow in This Tab*. Your own Copy is never blocked.
- Stored at `~/.config/el-terminal/settings.json`

**Ask AI**
- Side panel (toolbar **Ask** or `Ctrl+Shift+/`): prompt → reply; **Apply** / **Run** only on shell code blocks
- Follow-up questions keep the conversation (the last 8 questions and answers are sent along); **+** in the panel starts a new chat, and Explain always starts one. Enter sends, Shift+Enter adds a line
- Replies appear as they are written (streamed), then get their Apply/Run buttons when complete
- **Explain** (`Ctrl+Shift+E`, the right-click menu, or the panel's button): sends the last command and its output (or the selected text) to Ask and asks what went wrong. It always sends that text, even when terminal context sharing is off
- In-shell: type `?? your question` (or your configured prefix) and press Enter — the answer prints in the terminal below the command (panel stays closed)
- Terminal context (cwd, title, recent output) is sent only when **Share terminal context** is enabled; the Ask panel / in-shell output shows when sharing is active
- Streaming and non-streaming OpenAI-compatible `/chat/completions` responses
- Fully usable as a terminal when Ask is unconfigured or disabled

![Screenshot](image2.png)

## Shortcuts

| Shortcut | Action |
|----------|--------|
| `Ctrl+Shift+C` / `V` | Copy / Paste |
| `Ctrl+Shift+A` | Select all |
| `Ctrl+Shift+F` | Search scrollback (prefills a one-line selection) |
| `Ctrl+Shift+H` | Find in all tabs |
| `Ctrl+Shift+X` | Copy mode: select and copy with the keyboard |
| `Ctrl+Shift+↑` / `↓` | Jump to the previous / next command in the scrollback |
| `Enter` / `Shift+Enter` in search | Previous (older) / next (newer) match; `Ctrl+Shift+G` / `Ctrl+G` also work |
| `Esc` in search | Close search and return to the terminal |
| `Ctrl+Shift+T` | New tab |
| `Ctrl+PageUp` / `PageDown` | Previous / next tab |
| `Ctrl+Shift+PageUp` / `PageDown` | Move the tab left / right |
| `Ctrl+Shift+Z` | Reopen the last closed tab |
| `Ctrl+Shift+W` | Close pane (or tab if last pane) |
| `Ctrl+Shift+R` / `D` | Split right / down |
| `Ctrl+Shift+M` | Maximize the focused pane (on/off) |
| `Alt+Left` / `Right` / `Up` / `Down` | Focus pane in that direction |
| `Ctrl+Shift+,` | Settings |
| `Ctrl+Shift+/` | Toggle Ask panel |
| `Ctrl+Shift+P` | Command palette |
| `Ctrl+Shift+S` | Toggle the Saved Commands panel |
| `Ctrl+Shift+Space` | Quick select: label the URLs, paths, git hashes and IP addresses on screen; type a label to copy it (in capitals to paste it) |
| `Ctrl+Shift+B` | Broadcast input to every pane in the tab (on/off) |
| `Ctrl+Shift+E` | Explain the selected text, or the last command and its output, with Ask |
| `Ctrl+Shift+Q` | Quit |
| `Ctrl+=` / `Ctrl+-` / `Ctrl+0` | Zoom the focused pane in / out / reset |
| `Ctrl+scroll` | Zoom the pane under the mouse |
| `?? …` + Enter | In-shell Ask (prefix configurable) |

These are the defaults. Change any window shortcut in **Settings → Keyboard**; give a launch profile its own in **Settings → Profiles**.

![Screenshot](image3.png)

## Dependencies

```bash
sudo apt install build-essential pkg-config libgtk-4-dev libvte-2.91-gtk4-dev
```

Rust toolchain: https://rustup.rs (`cargo` + `rustc`).

If `libvte-2.91-gtk4-dev` is not installed system-wide, this repo can use a local copy under `.local-deps/` (picked up automatically by `build.rs` when present).

## Build & run

```bash
cargo run --release
```

If VTE was linked from `.local-deps/`:

```bash
export LD_LIBRARY_PATH="$PWD/.local-deps/usr/lib/x86_64-linux-gnu${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
cargo run --release
```

## CLI

```bash
el-terminal
el-terminal --working-directory=/path/to/dir
el-terminal --dir=/path/to/dir              # alias
el-terminal --new-window                    # accepted; every launch is a new window
el-terminal --command 'htop'                # or -e 'htop'
el-terminal --working-directory ~/src --command 'ls -la'
el-terminal --profile dev                   # open a launch profile (name, any case)
el-terminal --shortcuts                     # print your keyboard shortcuts
```

Paths with spaces or Unicode work as normal arguments. For directories whose names start with `-`, use the equals form: `--working-directory=/-odd-name`.

`--profile` opens that profile as the first tab, instead of restoring the last session; an unknown name opens a plain tab that says so.

`--command` / `-e` runs `$SHELL -c …` in the first pane (window closes when it exits). The working directory is passed to VTE’s spawn API (not via `bash -c "cd …"`). New tabs inherit the same folder because the process cwd is updated.

## Install a release

On Ubuntu 24.04 and later, add the package repository once, and new versions arrive with your other updates:

```bash
sudo wget -qO /etc/apt/keyrings/el-terminal.asc https://mohammaddan.github.io/el-terminal/el-terminal.asc
sudo wget -qO /etc/apt/sources.list.d/el-terminal.sources https://mohammaddan.github.io/el-terminal/el-terminal.sources
sudo apt update
sudo apt install el-terminal
```

Or download a package: each [release](https://github.com/mohammaddan/el-terminal/releases) has one for Ubuntu 24.04 (`.deb`), Fedora 44 and later (`.rpm`) and Arch Linux (`.pkg.tar.zst`):

```bash
sudo apt install ./el-terminal_*_amd64.deb          # Ubuntu / Debian
sudo dnf install ./el-terminal-*.x86_64.rpm         # Fedora
sudo pacman -U ./el-terminal-*-x86_64.pkg.tar.zst   # Arch
```

To build the Fedora or Arch package yourself, see `packaging/rpm/el-terminal.spec` and `packaging/arch/PKGBUILD`.

## Desktop integration (Ubuntu 24.04)

### Packages

```bash
cargo build --release
cargo deb                          # el-terminal
cargo deb --variant=nautilus       # el-terminal-nautilus (Nautilus menu)
sudo apt install ./target/debian/el-terminal_*.deb
sudo apt install ./target/debian/el-terminal-nautilus_*.deb
```

`el-terminal` **Recommends** `el-terminal-nautilus`. The Nautilus package depends on `python3-nautilus`.

### Default terminal

The `.deb` registers `/usr/bin/el-terminal` with `update-alternatives` for `x-terminal-emulator` (priority 50; does not force the selection or touch `gnome-terminal`).

```bash
sudo update-alternatives --config x-terminal-emulator
```

GNOME preferred terminal (used by some launchers):

```bash
gsettings set org.gnome.desktop.default-applications.terminal exec 'el-terminal'
gsettings set org.gnome.desktop.default-applications.terminal exec-arg '-e'
```

`xdg-terminal-exec` (optional, universe): prefer El-Terminal by putting `el-terminal.desktop` first in `~/.config/xdg-terminals.list`. See `packaging/xdg-terminals.list.example` (also installed under `/usr/share/doc/el-terminal/`).

### Open in El-Terminal (Nautilus)

After installing `el-terminal-nautilus`:

```bash
nautilus -q   # restart Files
```

Right-click a folder or the folder background → **Open in El-Terminal**. That runs:

```text
el-terminal --working-directory "/absolute/path"
```

as a direct argv list (safe for spaces, Unicode, and shell-special characters).

### Smoke test

```bash
./packaging/test-desktop-integration.sh
```

### UI smoke test

`tests/ui-smoke.sh` drives a real window in a throwaway home folder and checks the results through files the shells write: a crash report, a three-pane profile, typing, copy mode, pasting several lines, saved commands and their panel, Find in All Tabs and saving the session. CI runs it with bash, zsh and fish, inside an ssh login, and under both X11 (Xvfb) and Wayland (headless sway).

```bash
tests/ui-smoke.sh target/debug/el-terminal                          # bash on Xvfb
UI_SMOKE_SHELL=/usr/bin/fish tests/ui-smoke.sh target/debug/el-terminal
UI_SMOKE_BACKEND=wayland tests/ui-smoke.sh target/debug/el-terminal # needs sway and wtype
```

## Crash reports

If El-Terminal crashes, it saves a report (version, system, the error and a backtrace, with your home folder shown as `~`) under `~/.local/state/el-terminal/crashes/`, and says so when it next starts. **Menu → Report a Bug…** opens a pre-filled GitHub issue with it for you to read and send. Nothing is sent on its own.

## Ask AI setup

1. Open **Settings** and set:
   - **Endpoint** — API base URL (e.g. `https://api.openai.com/v1` or `http://localhost:11434/v1` for Ollama)
   - **API key** — bearer token (use any non-empty value if your local server ignores auth)
   - **Model** — e.g. `gpt-4o-mini` or an Ollama model name
   - Optionally enable **Share terminal context with Ask AI**
2. Ask from the side panel, or in the shell:

```text
?? how do I find large files under the current directory
```


The Packages workflow builds every package, installs each in a clean container and opens the app. It runs when a push to `main` changes the version or anything under `packaging/`, so push the release commit and wait for it to pass before pushing the tag. The Release workflow runs it again and publishes only if every package passes.

Each release's notes are its section in [CHANGELOG.md](CHANGELOG.md): add changes under **Unreleased** as you make them, and rename that heading to the version and date (`## 1.20.0 - 2027-01-31`) in the release commit. The release stops if the version has no section. Editing the changelog later updates the release pages too.

After a release, two more workflows can update an apt repository and the AUR. [packaging/README.md](packaging/README.md) has the one-time setup.

Optional checks before tagging:

```bash
cargo build --release
cargo deb
cargo deb --variant=nautilus
```

Inspect or edit the release after the workflow finishes:

```bash
gh release list
gh release view v0.4.0
```

## Layout

```
src/
  main.rs          # app entry + CSS
  app.rs           # window, tabs, drag, shortcuts, settings / Ask wiring
  ask.rs           # Ask side panel + in-shell Ask
  env_context.rs   # terminal / shell / DB environment for Ask pre-prompt
  llm.rs           # OpenAI-compatible chat client (stream + non-stream)
  settings.rs      # persisted settings model
  settings_ui.rs   # Settings dialog
  shortcuts.rs     # keyboard shortcuts: defaults, overrides, key matching
  theme_editor.rs  # color editing on the Appearance page
  profiles.rs      # launch profiles and their pane layouts
  find_all.rs      # Find in all tabs
  copy_mode.rs     # keyboard copy mode
  alt_screen.rs    # tells when a full-screen program is showing
  saved_panel.rs   # Saved Commands side panel
  session.rs       # session restore (layout, pane output, Ask conversation)
  paste.rs         # pasting, and the question before a risky one
  snippets.rs      # saved commands and their blanks
  shell_hooks.rs   # time and result of commands (hooks in shell/)
  system_theme.rs  # the desktop's light or dark mode
  notify.rs        # desktop notifications and their clicks
  blur.rs          # Wayland compositor backdrop blur
  tab_bar.rs       # pill tabs / chrome widgets
  terminal_tab.rs  # VTE session + palette + font
  context_menu.rs  # right-click menu + actions
  chrome.rs        # rounded frosted fill + grain
  theme.css        # colors and chrome
```

## License

MIT, see [LICENSE](LICENSE).
