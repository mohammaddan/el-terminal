# Graph Report - terminal-emulator  (2026-10-03)

## Corpus Check
- 186 files · ~102,954 words
- Verdict: corpus is large enough that graph structure adds value.

## Summary
- 440 nodes · 983 edges · 24 communities (20 shown, 4 thin omitted)
- Extraction: 100% EXTRACTED · 0% INFERRED · 0% AMBIGUOUS · INFERRED: 4 edges (avg confidence: 0.8)
- Token cost: 0 input · 0 output

## Graph Freshness
- Built from commit: `f2eb8006`
- Run `git rev-parse HEAD` and compare to check if the graph is stale.
- Run `graphify update .` after code changes (no API cost).

## Community Hubs (Navigation)
- [[_COMMUNITY_terminal_tab.rs|terminal_tab.rs]]
- [[_COMMUNITY_tab_bar.rs|tab_bar.rs]]
- [[_COMMUNITY_attach_context_menu|attach_context_menu]]
- [[_COMMUNITY_Rc|Rc]]
- [[_COMMUNITY_Terminal Emulator|Terminal Emulator]]
- [[_COMMUNITY_Tab|Tab]]
- [[_COMMUNITY_build_ui|build_ui]]
- [[_COMMUNITY_blur.rs|blur.rs]]
- [[_COMMUNITY_app.rs|app.rs]]
- [[_COMMUNITY_open_settings_dialog|open_settings_dialog]]
- [[_COMMUNITY_main.rs|main.rs]]
- [[_COMMUNITY_env_context.rs|env_context.rs]]
- [[_COMMUNITY_postinst|postinst]]
- [[_COMMUNITY_LaunchOptions|LaunchOptions]]
- [[_COMMUNITY_ElTerminalExtension|ElTerminalExtension]]
- [[_COMMUNITY_test-desktop-integration.sh|test-desktop-integration.sh]]
- [[_COMMUNITY_postinst|postinst]]
- [[_COMMUNITY_postrm|postrm]]
- [[_COMMUNITY_prerm|prerm]]
- [[_COMMUNITY_AppSettings|AppSettings]]
- [[_COMMUNITY_terminal_links.rs|terminal_links.rs]]
- [[_COMMUNITY_spawn|spawn]]
- [[_COMMUNITY_osc52.rs|osc52.rs]]

## God Nodes (most connected - your core abstractions)
1. `AppState` - 39 edges
2. `AppSettings` - 24 edges
3. `AskPanel` - 20 edges
4. `spawn()` - 17 edges
5. `with_copy_state()` - 14 edges
6. `parse_reply()` - 13 edges
7. `build_ui()` - 12 edges
8. `ThemeStyle` - 11 edges
9. `open_settings_dialog()` - 11 edges
10. `TerminalContext` - 10 edges

## Surprising Connections (you probably didn't know these)
- `run_shell_ask()` --calls--> `open_settings()`  [INFERRED]
  src/ask.rs → src/app.rs
- `open_settings_dialog()` --calls--> `theme_ids()`  [INFERRED]
  src/settings_ui.rs → src/settings.rs
- `open_settings_dialog()` --calls--> `theme_labels()`  [INFERRED]
  src/settings_ui.rs → src/settings.rs
- `AppState` --references--> `AskPanel`  [EXTRACTED]
  src/app.rs → src/ask.rs
- `AppState` --references--> `ChromeBackground`  [EXTRACTED]
  src/app.rs → src/chrome.rs

## Import Cycles
- None detected.

## Communities (24 total, 4 thin omitted)

### Community 0 - "terminal_tab.rs"
Cohesion: 0.12
Nodes (49): FnOnce, R, RGBA, apply_font(), apply_palette(), begin_drag(), cell_at(), copy_selection() (+41 more)

### Community 1 - "tab_bar.rs"
Cohesion: 0.36
Nodes (8): build_menu_button(), build_new_tab_button(), build_status_dot(), build_tab_pill(), build_window_controls(), Button, GtkBox, Label

### Community 2 - "attach_context_menu"
Cohesion: 0.36
Nodes (7): attach_context_menu(), install_navigation_actions(), install_window_actions(), ApplicationWindow, Fn, IsA, Widget

### Community 3 - "Rc"
Cohesion: 0.11
Nodes (21): AskPanel, build_ask_button(), clear_shell_input_line(), current_input_line(), extract_shell_ask_query(), extracts_after_bash_prompt(), extracts_after_oh_my_zsh_prompt(), extracts_hash_prefix() (+13 more)

### Community 4 - "Terminal Emulator"
Cohesion: 0.14
Nodes (13): Ask AI setup, Build & run, CLI, Default terminal, Dependencies, Desktop integration (Ubuntu 24.04), El-Terminal, Features (+5 more)

### Community 5 - "Tab"
Cohesion: 0.09
Nodes (57): Application, Cell, CssProvider, Orientation, Overlay, Paned, active_terminal(), add_tab() (+49 more)

### Community 6 - "build_ui"
Cohesion: 0.16
Nodes (33): ApiError, ask(), AskReply, assemble_sse_content(), ChatChoice, ChatMessage, ChatReply, ChatRequest (+25 more)

### Community 7 - "blur.rs"
Cohesion: 0.14
Nodes (24): Connection, Dispatch, Event, EventQueue, ExtBackgroundEffectManagerV1, ExtBackgroundEffectSurfaceV1, GlobalListContents, OrgKdeKwinBlur (+16 more)

### Community 8 - "app.rs"
Cohesion: 0.17
Nodes (15): Context, DrawingArea, ImageSurface, build_chrome_background(), build_noise_surface(), ChromeBackground, ChromePaint, hash2() (+7 more)

### Community 9 - "open_settings_dialog"
Cohesion: 0.17
Nodes (15): DropDown, find_descendant(), labeled_row(), open_settings_dialog(), Fn, GtkBox, IsA, Label (+7 more)

### Community 11 - "main.rs"
Cohesion: 0.43
Nodes (6): lookup_filename_option(), main(), Option, String, trim_c_string(), VariantDict

### Community 12 - "env_context.rs"
Cohesion: 0.17
Nodes (20): clip_output(), contains_any(), detect_kind(), detects_mysql_from_output(), detects_psql_from_title(), empty_hints_still_shell_when_shell_known(), EnvKind, file_uri_to_path() (+12 more)

### Community 14 - "LaunchOptions"
Cohesion: 0.33
Nodes (9): LaunchOptions, normalize_working_directory(), path_to_string(), Option, PathBuf, Result, String, store() (+1 more)

### Community 15 - "ElTerminalExtension"
Cohesion: 0.42
Nodes (3): FileInfo, MenuItem, ElTerminalExtension

### Community 16 - "test-desktop-integration.sh"
Cohesion: 0.90
Nodes (4): bad(), ok(), run_cwd_case(), test-desktop-integration.sh script

### Community 20 - "AppSettings"
Cohesion: 0.14
Nodes (24): AppSettings, bundled_themes_dirs(), default_ask_prefix(), default_theme_id(), default_theme_style(), load_theme_catalog(), load_theme_file(), load_themes_from_dir() (+16 more)

### Community 21 - "terminal_links.rs"
Cohesion: 0.20
Nodes (17): find_escape_end(), is_url_char(), link_color_for(), linkify(), linkify_skips_existing_escape_sequences(), linkify_wraps_http_url_with_color_and_hyperlink(), normalize_uri(), open_uri() (+9 more)

### Community 22 - "spawn"
Cohesion: 0.22
Nodes (25): Child, OwnedFd, Send, drain(), dup_fd(), open_pty_pair(), open_slave(), os_pipe() (+17 more)

### Community 23 - "osc52.rs"
Cohesion: 0.31
Nodes (10): base64_hello(), clipboard_payload(), decode_base64(), decodes_bel_terminated_clipboard_write(), decodes_sequence_split_across_chunks(), Osc52Sniffer, osc_end(), Option (+2 more)

## Knowledge Gaps
- **11 isolated node(s):** `Features`, `Shortcuts`, `Dependencies`, `Build & run`, `CLI` (+6 more)
  These have ≤1 connection - possible missing edges or undocumented components.
- **4 thin communities (<3 nodes) omitted from report** — run `graphify query` to explore isolated nodes.

## Suggested Questions
_Questions this graph is uniquely positioned to answer:_

- **Why does `AppSettings` connect `AppSettings` to `terminal_tab.rs`, `Rc`, `Tab`, `build_ui`, `open_settings_dialog`?**
  _High betweenness centrality (0.108) - this node is a cross-community bridge._
- **Why does `TerminalContext` connect `env_context.rs` to `Rc`, `build_ui`?**
  _High betweenness centrality (0.076) - this node is a cross-community bridge._
- **Why does `AppState` connect `Tab` to `app.rs`, `Rc`, `AppSettings`?**
  _High betweenness centrality (0.068) - this node is a cross-community bridge._
- **What connects `Features`, `Shortcuts`, `Dependencies` to the rest of the system?**
  _11 weakly-connected nodes found - possible documentation gaps or missing edges._
- **Should `terminal_tab.rs` be split into smaller, more focused modules?**
  _Cohesion score 0.11510204081632654 - nodes in this community are weakly interconnected._
- **Should `Rc` be split into smaller, more focused modules?**
  _Cohesion score 0.10526315789473684 - nodes in this community are weakly interconnected._
- **Should `Terminal Emulator` be split into smaller, more focused modules?**
  _Cohesion score 0.14285714285714285 - nodes in this community are weakly interconnected._