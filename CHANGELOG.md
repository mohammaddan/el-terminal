# Changelog

What changed for people using El-Terminal. Each version's section becomes the
notes on its [release page](https://github.com/mohammaddan/el-terminal/releases).

## 1.23.1 - 2026-12-29

### Changed
- The right-click and title bar menus are much shorter, so they fit small screens: tighter rows, a divider between groups, and submenus for **Tab** and **Focus Pane**.

### Fixed
- The right-click menu shrank, or didn't show at all, when you clicked near the bottom of the window. It now moves up to fit.

## 1.23.0 - 2026-12-28

### Added
- **Saved Commands panel**: click **Saved** in the title bar or press `Ctrl+Shift+S` to filter, run, insert, edit or delete your saved commands. Deleting offers **Undo**. It is hidden until you open it, like the Ask panel.
- **Save Command…** in the right-click menu saves the command you clicked under a name, ready to pick in the command palette. The palette's **Save Last Command** does the same for the newest one. In shells other than bash, zsh and fish, or with **Command time and result** off, the form may include part of the prompt to edit out.

### Fixed
- Filling in a saved command's blank with a longer value could close the form, and the rest of what you typed went to the shell.
- After running several lines at once, commands typed at a prompt ending in `> ` could go unmarked: no line between them, and no jumping to them.

## 1.22.0 - 2026-12-28

### Added
- `el-terminal --shortcuts` prints your current keyboard shortcuts in any terminal, with the El-Terminal logo beside them when there is room.

### Changed
- The shortcut list shown when the first window opens has the logo too, and also appears when the last session is restored.

## 1.21.0 - 2026-12-24

### Added
- **Command time and result**: the line below a command shows how long it took (from one second) and turns red with the exit status if it failed. The command palette has **Go to Previous Failed Command** and **Explain Last Failed Command**; give them shortcuts in **Settings → Keyboard**. New bash, zsh and fish panes load a small hook for this, without changing your shell's files. Turn it off in **Settings → Terminal → Command time and result**.
- **Paste protection**: pasting several lines, `sudo`, or hidden characters first shows the text and asks. When broadcasting, it says how many panes will get it. Turn it off in **Settings → Terminal → Ask before risky pastes**.
- **Saved commands** (**Settings → Saved Commands**): name a command such as `ssh -p {port=22} {user}@{host}`, pick it in the command palette, and fill in the blanks. It waits at the prompt until you press Enter.
- **Follow light and dark mode** (**Settings → Appearance**): choose a second theme for when your desktop is in light mode.

### Fixed
- Command palette: pressing Enter right after typing could run the action selected before.

## 1.20.1 - 2026-12-24

### Added
- Releases include `el-terminal-nautilus`, which adds **Open in El-Terminal** to the Files menu.

### Fixed
- A "finished" notification could name the shell instead of the command, when the command was noticed just as it started.

## 1.20.0 - 2026-12-24

### Added
- Themes set the color of the line between panes and the line between commands (`pane_separator` and `prompt_separator`). Change both, opacity included, in **Settings → Appearance → Window colors**. Custom themes without them keep the look they had.
- Release pages list what changed.

## 1.19.3 - 2026-12-24

### Fixed
- Fedora: the app no longer crashes on installs without `libGLESv2`; the package now asks for it.

### Changed
- The Fedora package is built for Fedora 44 and later. Fedora 41 is out of support.
- Every package is installed and opened on a clean system before a release goes out.
- All packages include the MIT license text.

## 1.19.2 - 2026-12-24

### Added
- Arch Linux package.

## 1.19.1 - 2026-12-22

- No changes to the app. This release tried to fix the Arch package build, which first worked in 1.19.2.

## 1.19.0 - 2026-12-22

### Added
- Crash reports: after a crash, a report is saved on your computer and the next start tells you. **Menu → Report a Bug…** opens it as a GitHub issue for you to check and send. Nothing is sent on its own.
- Fedora package.

### Fixed
- The app no longer crashes at start when its themes folder is missing.

## 1.18.1 - 2026-12-22

### Changed
- Large output uses less CPU, about the same as plain VTE.
- Find in All Tabs opens without freezing the window, and searches about twice as fast.

## 1.18.0 - 2026-12-22

### Added
- Launch profiles can open several panes (side by side, stacked or in a grid), each with its own folder and command. A profile can have its own shortcut, and `--profile NAME` opens one from the command line.
- Find in All Tabs (Ctrl+Shift+H) searches every pane and jumps to the match.
- Copy mode (Ctrl+Shift+X): move, select and copy with vim-style keys.

## 1.17.0 - 2026-12-21

### Added
- Maximize a pane, reorder tabs, and reopen a closed tab.
- Launch profiles: named folders and commands that open in a new tab.

### Fixed
- Closing with vim or less open saves the normal screen.
- Restored background tabs keep their divider positions.
- The terminal gets the keyboard back when the menu closes.

## 1.16.0 - 2026-12-21

### Added
- **Settings → Keyboard**: change any window shortcut.
- **Settings → Appearance**: change any terminal, palette or window color, with a live preview.
- Each pane's output and the Ask conversation come back on the next start.
- Clicking a desktop notification shows the tab it came from.

## 1.15.0 - 2026-12-20

### Added
- Ask remembers the conversation, so you can ask follow-up questions.
- Quick select (Ctrl+Shift+Space) labels links, paths, git hashes and IP addresses on screen, to copy or paste them.

## 1.14.0 - 2026-12-20

### Added
- Ask shows replies as they are written.
- Command palette (Ctrl+Shift+P).
- Copy or explain a command's output from the right-click menu.

### Fixed
- Lines between commands and prompt jumps work with two-line zsh prompts.

## 1.13.0 - 2026-12-19

### Added
- Rename tabs by double-clicking them.
- Broadcast input (Ctrl+Shift+B): type in every pane of a tab at once.

### Changed
- An idle terminal no longer uses any CPU.

## 1.12.0 - 2026-12-19

### Added
- Explain with Ask (Ctrl+Shift+E): explains the last command and its output, or the selected text.

### Changed
- The Settings window has pages, and a font picker that lists only monospace fonts.

## 1.11.0 - 2026-12-16

### Added
- A thin line between commands.
- A short list of shortcuts in the first tab.

### Changed
- Split panes have a single thin divider.

## 1.10.0 - 2026-12-15

### Added
- A bell in a tab you're not looking at marks the tab, and notifies you when the window is in the background.

## 1.9.0 - 2026-12-15

### Added
- Ctrl+Shift+Up/Down jump between commands in the scrollback.

## 1.8.0 - 2026-12-15

### Added
- Zoom one pane with Ctrl+=, Ctrl+-, Ctrl+0 or Ctrl+scroll.
- Drop files on a pane to paste their paths.

## 1.7.0 - 2026-12-15

### Added
- Notifications when a long command finishes in a tab you're not looking at.
- A thin scrollbar on each pane.

## 1.6.0 - 2026-12-15

### Added
- Tabs, splits and folders come back on the next start.

## 1.5.1 - 2026-12-15

### Fixed
- Programs notice a window resize at once instead of up to 200 ms later.

## 1.5.0 - 2026-12-15

### Added
- El-Terminal asks before a program copies to the clipboard (OSC 52).

## 1.4.0 - 2026-12-15

### Added
- Search the scrollback (Ctrl+Shift+F).

## 1.3.1 - 2026-12-15

### Fixed
- Closing a pane ends its shell and frees its memory.
- A command's last output is no longer lost when the shell exits.
- Selecting text no longer copies it on its own.
- Copying works with wide characters.

## 1.3.0 - 2026-10-04

### Fixed
- Copying text.

## 1.2.0 - 2026-08-22

### Added
- Links in the terminal can be opened.

## 1.1.0 - 2026-08-17

### Added
- Shortcuts for moving between tabs and panes.

## 1.0.0 - 2026-08-14

### Fixed
- Resizing the window.
