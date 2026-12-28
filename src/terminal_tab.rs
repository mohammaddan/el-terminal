use crate::pty_bridge::{BridgeEvent, FinishedCommand};
use crate::settings::{AppSettings, ClipboardWrite, ThemeStyle};
use crate::shell_hooks::{CommandResult, HookEvent};
use crate::terminal_links;
use gtk4::gdk::prelude::DisplayExt;
use gtk4::gdk::{ButtonEvent, EventType, RGBA};
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use gtk4::{
    EventControllerLegacy, EventControllerMotion, EventSequenceState, GestureClick,
    PropagationPhase,
};
use pango::FontDescription;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::env;
use std::rc::Rc;
use vte4::prelude::*;
use vte4::{Format, PtyFlags, Terminal};

/// Accent CSS classes cycling across tabs (green / blue / purple).
pub const ACCENT_CLASSES: [&str; 3] = ["green", "blue", "purple"];

/// How to start the PTY child for a new terminal pane.
#[derive(Clone, Debug, Default)]
pub struct SpawnOpts {
    /// Override cwd; when `None`, uses the process current directory.
    pub working_directory: Option<String>,
    /// When set, run `$SHELL -c <command>` instead of an interactive shell.
    pub command: Option<String>,
}

/// A new terminal and the widget to put in the tab's tree for it (see
/// `pane_node`). Insert the node right away: until it has a parent, the
/// returned handle is the only thing keeping it alive.
pub fn create_terminal(settings: &AppSettings) -> (Terminal, gtk4::Widget) {
    create_terminal_with(settings, SpawnOpts::default())
}

pub fn create_terminal_with(settings: &AppSettings, spawn: SpawnOpts) -> (Terminal, gtk4::Widget) {
    let terminal = Terminal::new();
    terminal.set_hexpand(true);
    terminal.set_vexpand(true);
    terminal.set_size_request(0, 0);
    terminal.set_scrollback_lines(10_000);
    terminal.set_mouse_autohide(true);
    terminal_links::setup(&terminal, &settings.active_style().accent_blue);
    terminal.set_cursor_blink_mode(vte4::CursorBlinkMode::On);
    terminal.set_clear_background(false);
    let node = wrap_with_scrollbar(&terminal);

    apply_font(&terminal, settings);
    apply_palette(&terminal, settings.active_style());
    install_copy_handlers(&terminal);
    install_resize_watch(&terminal);
    install_file_drop(&terminal);
    crate::paste::install(&terminal);
    crate::prompt_marks::install(&terminal);
    spawn_shell(&terminal, &spawn);
    (terminal, node.upcast())
}

/// CSS class of the overlay that holds a terminal and its scrollbar.
const PANE_CLASS: &str = "terminal-pane";
/// How long the scrollbar stays after the last scroll.
const SCROLLBAR_LINGER: std::time::Duration = std::time::Duration::from_millis(1200);

/// The widget that represents this pane in a tab's widget tree (stack child
/// or split side): the overlay around the terminal and its scrollbar.
pub fn pane_node(terminal: &Terminal) -> gtk4::Widget {
    terminal
        .parent()
        .filter(|parent| parent.has_css_class(PANE_CLASS))
        .unwrap_or_else(|| terminal.clone().upcast())
}

/// Put the terminal in an overlay with a thin scrollbar on its right edge,
/// driven by VTE's own adjustment (like GNOME Terminal, not a ScrolledWindow,
/// which mis-sizes VTE and only shows a scrollbar when it thinks the child
/// overflows). The scrollbar shows while you scroll through the scrollback or
/// hover the edge, and fades out shortly after; output streaming at the
/// bottom does not make it flash.
fn wrap_with_scrollbar(terminal: &Terminal) -> gtk4::Overlay {
    let overlay = gtk4::Overlay::new();
    overlay.add_css_class(PANE_CLASS);
    overlay.set_hexpand(true);
    overlay.set_vexpand(true);
    overlay.set_child(Some(terminal));
    overlay.add_overlay(&crate::prompt_marks::separator_layer(terminal));

    let adjustment = terminal.vadjustment().unwrap_or_else(|| {
        let adjustment = gtk4::Adjustment::new(0.0, 0.0, 0.0, 1.0, 1.0, 0.0);
        terminal.set_vadjustment(Some(&adjustment));
        adjustment
    });
    let bar = gtk4::Scrollbar::new(gtk4::Orientation::Vertical, Some(&adjustment));
    bar.add_css_class("terminal-scrollbar");
    bar.set_halign(gtk4::Align::End);
    bar.set_valign(gtk4::Align::Fill);
    overlay.add_overlay(&bar);

    let fade = Rc::new(ScrollbarFade::default());
    let has_scrollback = |a: &gtk4::Adjustment| a.upper() - a.lower() > a.page_size() + 0.5;
    bar.set_visible(has_scrollback(&adjustment));

    let weak_bar = bar.downgrade();
    adjustment.connect_changed(move |adjustment| {
        if let Some(bar) = weak_bar.upgrade() {
            bar.set_visible(has_scrollback(adjustment));
        }
    });

    let weak_bar = bar.downgrade();
    let on_scroll = fade.clone();
    adjustment.connect_value_changed(move |adjustment| {
        let at_bottom = adjustment.value() + adjustment.page_size() >= adjustment.upper() - 0.5;
        // Leaving or returning to the bottom is the user scrolling; staying
        // there is just new output.
        let was_at_bottom = on_scroll.at_bottom.replace(at_bottom);
        if at_bottom && was_at_bottom {
            return;
        }
        if let Some(bar) = weak_bar.upgrade() {
            on_scroll.reveal(&bar);
        }
    });

    let hover = gtk4::EventControllerMotion::new();
    let on_enter = fade.clone();
    hover.connect_enter(move |controller, _, _| {
        on_enter.hovered.set(true);
        if let Some(bar) = controller.widget() {
            on_enter.reveal(&bar);
        }
    });
    let on_leave = fade;
    hover.connect_leave(move |controller| {
        on_leave.hovered.set(false);
        if let Some(bar) = controller.widget() {
            on_leave.reveal(&bar);
        }
    });
    bar.add_controller(hover);

    overlay
}

/// Show/hide state for one pane's scrollbar.
struct ScrollbarFade {
    hide_timer: RefCell<Option<glib::SourceId>>,
    hovered: Cell<bool>,
    at_bottom: Cell<bool>,
}

impl Default for ScrollbarFade {
    fn default() -> Self {
        Self {
            hide_timer: RefCell::new(None),
            hovered: Cell::new(false),
            at_bottom: Cell::new(true),
        }
    }
}

impl ScrollbarFade {
    /// Show the bar now and (re)start the timer that hides it.
    fn reveal(self: &Rc<Self>, bar: &impl IsA<gtk4::Widget>) {
        bar.add_css_class("revealed");
        if let Some(timer) = self.hide_timer.borrow_mut().take() {
            timer.remove();
        }
        let weak_bar = bar.as_ref().downgrade();
        let weak_self = Rc::downgrade(self);
        let timer = glib::timeout_add_local_once(SCROLLBAR_LINGER, move || {
            let Some(fade) = weak_self.upgrade() else {
                return;
            };
            fade.hide_timer.borrow_mut().take();
            if fade.hovered.get() {
                return;
            }
            if let Some(bar) = weak_bar.upgrade() {
                bar.remove_css_class("revealed");
            }
        });
        *self.hide_timer.borrow_mut() = Some(timer);
    }
}

pub fn apply_font(terminal: &Terminal, settings: &AppSettings) {
    let font = FontDescription::from_string(&settings.font_description());
    terminal.set_font(Some(&font));
}

/// Smallest and largest per-pane zoom (VTE font scale).
const ZOOM_MIN: f64 = 0.5;
const ZOOM_MAX: f64 = 3.0;
/// Each zoom step changes the font scale by this factor.
const ZOOM_STEP: f64 = 1.1;

/// The font scale after `steps` zoom steps (positive zooms in) from `scale`,
/// kept in range and snapped back to exactly 1.0 when it lands near it.
fn zoomed_scale(scale: f64, steps: i32) -> f64 {
    let next = (scale * ZOOM_STEP.powi(steps)).clamp(ZOOM_MIN, ZOOM_MAX);
    if (next - 1.0).abs() < 0.02 {
        1.0
    } else {
        next
    }
}

/// Zoom one pane in (`steps` > 0) or out, leaving the font size setting and
/// the other panes alone.
pub fn zoom(terminal: &Terminal, steps: i32) {
    terminal.set_font_scale(zoomed_scale(terminal.font_scale(), steps));
}

/// Undo `zoom` on one pane.
pub fn reset_zoom(terminal: &Terminal) {
    terminal.set_font_scale(1.0);
}

/// Quote a path for a POSIX shell: as is when it only has characters no shell
/// treats specially, otherwise in single quotes.
fn shell_quote(path: &str) -> String {
    let plain = !path.is_empty()
        && path
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_-./+,:=@%".contains(c));
    if plain {
        path.to_string()
    } else {
        format!("'{}'", path.replace('\'', "'\\''"))
    }
}

/// The text a drop of these files pastes: their quoted paths (or URIs for
/// files with no local path), space separated, with a trailing space so the
/// next word can be typed straight away.
fn dropped_files_text(files: &[gio::File]) -> String {
    let mut text = files
        .iter()
        .map(|file| match file.path() {
            Some(path) => shell_quote(&path.to_string_lossy()),
            None => shell_quote(&file.uri()),
        })
        .collect::<Vec<_>>()
        .join(" ");
    if !text.is_empty() {
        text.push(' ');
    }
    text
}

/// Dropping files on a pane pastes their paths, quoted for the shell; dropping
/// text pastes the text. Both go through the normal paste path, so bracketed
/// paste applies and nothing runs until you press Enter.
fn install_file_drop(terminal: &Terminal) {
    let target = gtk4::DropTarget::new(glib::Type::INVALID, gtk4::gdk::DragAction::COPY);
    target.set_types(&[gtk4::gdk::FileList::static_type(), glib::Type::STRING]);
    let weak = terminal.downgrade();
    target.connect_drop(move |_, value, _, _| {
        let Some(terminal) = weak.upgrade() else {
            return false;
        };
        let text = if let Ok(list) = value.get::<gtk4::gdk::FileList>() {
            dropped_files_text(&list.files())
        } else if let Ok(text) = value.get::<String>() {
            text
        } else {
            return false;
        };
        if text.is_empty() {
            return false;
        }
        terminal.grab_focus();
        crate::paste::paste_text(&terminal, &text);
        true
    });
    terminal.add_controller(target);
}

pub fn apply_palette(terminal: &Terminal, style: &ThemeStyle) {
    let fg = parse_rgba(&style.terminal_fg);
    let bg = RGBA::new(
        style.terminal_bg[0],
        style.terminal_bg[1],
        style.terminal_bg[2],
        style.terminal_bg[3],
    );

    let palette: Vec<RGBA> = style.palette.iter().map(|h| parse_rgba(h)).collect();
    let refs: Vec<&RGBA> = palette.iter().collect();
    terminal.set_colors(Some(&fg), Some(&bg), &refs);
}

fn parse_rgba(hex: &str) -> RGBA {
    RGBA::parse(hex).unwrap_or_else(|_| RGBA::new(1.0, 1.0, 1.0, 1.0))
}

pub fn spawn_shell(terminal: &Terminal, spawn: &SpawnOpts) {
    let shell = env::var("SHELL").unwrap_or_else(|_| "/bin/bash".into());
    let cwd = spawn.working_directory.clone().or_else(|| {
        env::current_dir()
            .ok()
            .and_then(|p| p.to_str().map(|s| s.to_string()))
    });

    let argv_owned: Vec<String> = match &spawn.command {
        Some(cmd) => vec![shell.clone(), "-c".into(), cmd.clone()],
        None => vec![shell.clone()],
    };
    let argv: Vec<&str> = argv_owned.iter().map(String::as_str).collect();

    // Respawning on the same widget: hang up the previous shell first, or its
    // bridge keeps it alive in the background.
    stop_bridge(terminal);
    // "Always allow in this tab" was granted to the program that just went away.
    with_copy_state(terminal, |state| {
        state.osc52_allowed = false;
        state.osc52_pending = None;
    });

    let (tx, rx) = std::sync::mpsc::channel::<BridgeEvent>();
    let sink = NEXT_SINK.replace(NEXT_SINK.get() + 1);
    EVENT_SINKS.with(|sinks| sinks.borrow_mut().insert(sink, (terminal.downgrade(), rx)));
    let bridge = crate::pty_bridge::spawn(
        terminal,
        &shell,
        cwd.as_deref(),
        spawn.command.as_deref(),
        move |event| {
            // Wake the main loop only when there is something to handle, so
            // idle panes cost nothing.
            if tx.send(event).is_ok() {
                glib::MainContext::default().invoke(move || deliver_events(sink));
            }
        },
    );
    match bridge {
        Ok(handle) => {
            BRIDGES.with(|map| {
                map.borrow_mut()
                    .insert(terminal_key(terminal), (handle, sink));
            });
            return;
        }
        Err(err) => {
            eprintln!("pty bridge unavailable, falling back to VTE spawn: {err}");
            EVENT_SINKS.with(|sinks| sinks.borrow_mut().remove(&sink));
        }
    }

    // spawn_async already watches the child and emits `child-exited`; do not
    // also call watch_child — that double-reaps and triggers GLib waitid warnings.
    terminal.spawn_async(
        PtyFlags::DEFAULT,
        cwd.as_deref(),
        &argv,
        &[],
        glib::SpawnFlags::DEFAULT,
        || {},
        -1,
        None::<&gio::Cancellable>,
        move |result| {
            if let Err(err) = result {
                eprintln!("failed to spawn shell: {err}");
            }
        },
    );
}

pub fn copy_selection(terminal: &Terminal) {
    if let Some(text) = current_selection(terminal) {
        publish_clipboard(terminal, &text);
        return;
    }
    // A live app (an agent redraw, a spinner) clears the highlight as soon as
    // the mouse is released. The text was snapshotted then; put it back.
    if let Some(text) = recall_clipboard(terminal) {
        set_clipboard_text(terminal, &text);
    }
}

/// Paste text into the PTY without a trailing newline (user confirms with Enter).
pub fn feed_text(terminal: &Terminal, text: &str) {
    terminal.feed_child(text.as_bytes());
}

/// Write bytes to the terminal display as if from the child (does not send to the PTY).
/// URLs are styled with the theme link color and OSC 8 hyperlinks for click-to-open.
pub fn feed_output(terminal: &Terminal, text: &str) {
    let styled = terminal_links::linkify(text, &terminal_links::link_color_for(terminal));
    terminal.feed(styled.as_bytes());
}

pub fn select_all(terminal: &Terminal) {
    terminal.select_all();
}

/// Pixels of movement before a press counts as a text drag.
const DRAG_THRESHOLD_PX: f64 = 8.0;

/// How long a remembered selection stays copyable after its highlight is gone.
const RECALL_WINDOW: std::time::Duration = std::time::Duration::from_secs(10);

#[derive(Default)]
struct CopyState {
    /// Text the user last selected, kept so Copy still works after a live app
    /// redraw wipes the highlight. Never written to the clipboard by itself.
    last_text: Option<(String, std::time::Instant)>,
    drag: Option<Drag>,
    /// The user chose "Always allow in this tab" for OSC 52 clipboard writes.
    osc52_allowed: bool,
    /// Latest OSC 52 text waiting on an open prompt. Newer writes replace it,
    /// so a chatty program shows one prompt, not a stack of them.
    osc52_pending: Option<String>,
    /// Lines of the shortcut list shown in this pane.
    shortcut_list: Vec<String>,
    /// Output from the last session shown at the top of this pane.
    restored: Option<String>,
}

struct Drag {
    x: f64,
    y: f64,
    last_x: f64,
    last_y: f64,
    col: i64,
    row: i64,
    moved: bool,
    /// Selection text at button press, before VTE handles the event.
    selection_at_press: Option<String>,
}

/// Inclusive start, exclusive end column. `end_row` is inclusive.
#[derive(Debug, PartialEq, Eq)]
struct TextSpan {
    start_row: i64,
    start_col: i64,
    end_row: i64,
    end_col: i64,
}

/// A terminal and the queue its bridge's events wait in.
type EventSink = (
    glib::WeakRef<Terminal>,
    std::sync::mpsc::Receiver<BridgeEvent>,
);

thread_local! {
    static COMMAND_FINISHED: RefCell<Option<CommandFinishedHandler>> = const { RefCell::new(None) };
    static CLIPBOARD_POLICY: Cell<ClipboardWrite> = const { Cell::new(ClipboardWrite::Ask) };
    static COPY_STATE: RefCell<HashMap<usize, CopyState>> = RefCell::new(HashMap::new());
    /// Each running bridge, and the key of its entry in `EVENT_SINKS`.
    static BRIDGES: RefCell<HashMap<usize, (crate::pty_bridge::BridgeHandle, u64)>> =
        RefCell::new(HashMap::new());
    /// Where each bridge's events wait for the main thread, by key.
    static EVENT_SINKS: RefCell<HashMap<u64, EventSink>> =
        RefCell::new(HashMap::new());
    static NEXT_SINK: Cell<u64> = const { Cell::new(0) };
}

/// Handle the events a bridge has queued for its terminal.
fn deliver_events(sink: u64) {
    let (terminal, events) = EVENT_SINKS.with(|sinks| {
        let mut sinks = sinks.borrow_mut();
        let Some((weak, rx)) = sinks.get(&sink) else {
            return (None, Vec::new());
        };
        let events: Vec<BridgeEvent> = rx.try_iter().collect();
        let terminal = weak.upgrade();
        if terminal.is_none() {
            sinks.remove(&sink);
        }
        (terminal, events)
    });
    let Some(terminal) = terminal else {
        return;
    };
    for event in events {
        match event {
            BridgeEvent::Clipboard(text) if !text.is_empty() => {
                offer_program_clipboard(&terminal, text);
            }
            BridgeEvent::Clipboard(_) => {}
            BridgeEvent::CommandFinished(done) => {
                // Shells without the hook still get the time.
                let result = CommandResult {
                    status: None,
                    duration: done.duration,
                };
                crate::prompt_marks::finish(&terminal, result);
                notify_command_finished(&terminal, &done);
            }
            BridgeEvent::Hook(HookEvent::Started(command)) => {
                crate::prompt_marks::set_typed(&terminal, command);
            }
            BridgeEvent::Hook(HookEvent::Ended(result)) => {
                crate::prompt_marks::finish(&terminal, result);
            }
        }
    }
}

/// What is stored for live terminals, for leak tests: bridges, event
/// queues, copy state, and prompt marks.
#[cfg(test)]
fn registry_sizes() -> [usize; 5] {
    [
        BRIDGES.with(|m| m.borrow().len()),
        EVENT_SINKS.with(|m| m.borrow().len()),
        COPY_STATE.with(|m| m.borrow().len()),
        crate::prompt_marks::pane_count(),
        crate::paste::trusted_count(),
    ]
}

#[cfg(test)]
fn shell_pid(terminal: &Terminal) -> Option<u32> {
    BRIDGES.with(|m| {
        m.borrow()
            .get(&terminal_key(terminal))
            .map(|(h, _)| h.pid())
    })
}

/// Whether the pane's shell, rather than a program it started, owns the
/// terminal. Assumed true when the shell runs without the bridge.
pub fn shell_has_foreground(terminal: &Terminal) -> bool {
    BRIDGES.with(|map| {
        map.borrow()
            .get(&terminal_key(terminal))
            .is_none_or(|(handle, _)| handle.shell_has_foreground())
    })
}

/// Whether a full-screen program (vim, less) shows the alternate screen.
pub fn on_alt_screen(terminal: &Terminal) -> bool {
    BRIDGES.with(|map| {
        map.borrow()
            .get(&terminal_key(terminal))
            .is_some_and(|(handle, _)| handle.on_alt_screen())
    })
}

/// Put the normal screen back under a full-screen program, so its scrollback
/// can be read. Only for a window that is closing: the program isn't told.
pub fn leave_alt_screen(terminal: &Terminal) {
    terminal.feed(b"\x1b[?1049l");
}

/// Whether the shell is reading a command line, not a question its startup
/// files ask (such as oh-my-zsh's update check), which would take the first
/// key typed as the answer.
fn accepts_commands(terminal: &Terminal) -> bool {
    BRIDGES.with(|map| {
        map.borrow()
            .get(&terminal_key(terminal))
            .is_some_and(|(handle, _)| handle.shell_has_foreground() && handle.accepts_commands())
    })
}

/// Type `command` and Enter in a new pane once its shell shows a prompt, so
/// it lands in the shell's history and leaves a prompt when it ends.
pub fn run_at_prompt(terminal: &Terminal, command: &str) {
    const POLL: std::time::Duration = std::time::Duration::from_millis(50);
    /// Give up when the shell is still busy (its startup asks something).
    const ATTEMPTS: u32 = 1200;
    let command = command.trim().to_string();
    if command.is_empty() {
        return;
    }
    let weak = terminal.downgrade();
    let attempts = Cell::new(0);
    let ready = Cell::new(0);
    glib::timeout_add_local(POLL, move || {
        let Some(terminal) = weak.upgrade() else {
            return glib::ControlFlow::Break;
        };
        attempts.set(attempts.get() + 1);
        // Twice in a row, so a prompt still being drawn is finished.
        let at_prompt = accepts_commands(&terminal);
        ready.set(if at_prompt { ready.get() + 1 } else { 0 });
        if ready.get() < 2 {
            return if attempts.get() < ATTEMPTS {
                glib::ControlFlow::Continue
            } else {
                glib::ControlFlow::Break
            };
        }
        feed_text(&terminal, &command);
        // Enter once the line shows, so it is marked like a typed command.
        let weak = weak.clone();
        glib::timeout_add_local_once(POLL * 2, move || {
            if let Some(terminal) = weak.upgrade() {
                crate::prompt_marks::record(&terminal);
                feed_text(&terminal, "\r");
            }
        });
        glib::ControlFlow::Break
    });
}

/// Run a line in a pane now, in place of anything half typed there. In a
/// full-screen program (vim, tmux) it is only put in: what is typed there
/// already can't be cleared, and Enter would run both.
pub fn run_line(terminal: &Terminal, line: &str) {
    terminal.grab_focus();
    if on_alt_screen(terminal) {
        terminal.paste_text(line);
        return;
    }
    // Ctrl+E, Ctrl+U: Ctrl+U alone keeps what is after the cursor in bash.
    feed_text(terminal, "\u{5}\u{15}");
    terminal.paste_text(line);
    // Enter once the line shows, so it is marked like a typed command.
    let weak = terminal.downgrade();
    glib::timeout_add_local_once(std::time::Duration::from_millis(100), move || {
        if let Some(terminal) = weak.upgrade() {
            crate::prompt_marks::record(&terminal);
            feed_text(&terminal, "\r");
        }
    });
}

/// How many lines the pane's shell prompt takes (1 unless zsh shows more).
pub fn prompt_lines(terminal: &Terminal) -> i64 {
    BRIDGES.with(|map| {
        map.borrow()
            .get(&terminal_key(terminal))
            .map_or(1, |(handle, _)| handle.prompt_lines() as i64)
    })
}

/// What the pane shows, for restoring on the next start: up to the last
/// [`session::OUTPUT_MAX_LINES`] rows, without the live prompt. `None` when
/// there is nothing but the prompt.
pub fn output_text(terminal: &Terminal) -> Option<String> {
    // Nothing was run since the last restore: keep that text as it was, so
    // its "restored" line and leftover prompts don't pile up.
    let untouched = BRIDGES.with(|map| {
        map.borrow()
            .get(&terminal_key(terminal))
            .is_some_and(|(handle, _)| !handle.line_entered())
    });
    if untouched {
        if let Some(text) = with_copy_state(terminal, |state| state.restored.clone()) {
            return Some(text);
        }
    }
    let (_, cursor_row) = terminal.cursor_position();
    // At the prompt, leave it out: the new shell prints its own.
    let end = if shell_has_foreground(terminal) {
        cursor_row - prompt_lines(terminal)
    } else {
        cursor_row
    };
    if end < 0 {
        return None;
    }
    let start = (end - crate::session::OUTPUT_MAX_LINES as i64 + 1).max(0);
    let (text, _) =
        terminal.text_range_format(Format::Text, start, 0, end, terminal.column_count());
    // The next start shows the list again.
    let list = with_copy_state(terminal, |state| state.shortcut_list.clone());
    let text = crate::welcome::remove_lines(text.as_deref().unwrap_or(""), &list);
    let text = crate::session::tail_output(
        &text,
        crate::session::OUTPUT_MAX_LINES,
        crate::session::OUTPUT_MAX_BYTES,
    );
    (!text.trim().is_empty()).then_some(text)
}

/// Most rows of scrollback read for Find in All Tabs.
const SCROLLBACK_ROWS: i64 = 10_000;

/// All the text a pane holds, oldest first, one line per line of output.
pub fn scrollback_text(terminal: &Terminal) -> String {
    let (_, cursor_row) = terminal.cursor_position();
    // Below the cursor there can be more, e.g. a full-screen program.
    let end = cursor_row.max(0) + terminal.row_count();
    let kept = terminal.scrollback_lines();
    let kept = if kept < 0 {
        SCROLLBACK_ROWS
    } else {
        kept.min(SCROLLBACK_ROWS)
    };
    let start = (end - kept - terminal.row_count()).max(0);
    let (text, _) =
        terminal.text_range_format(Format::Text, start, 0, end, terminal.column_count());
    text.map(|t| t.to_string()).unwrap_or_default()
}

/// Show the shortcut list in a new pane, before the shell's first prompt.
pub fn show_shortcut_list(terminal: &Terminal, (text, lines): (String, Vec<String>)) {
    terminal.feed(text.as_bytes());
    with_copy_state(terminal, |state| state.shortcut_list = lines);
}

/// Put output saved by the last session back in a new pane, with a dim line
/// under it, before the shell prints its first prompt.
pub fn show_restored_output(terminal: &Terminal, text: &str) {
    let mut bytes = text.replace('\n', "\r\n");
    bytes.push_str("\r\n\x1b[2m── restored from last session ──\x1b[0m\r\n");
    terminal.feed(bytes.as_bytes());
    with_copy_state(terminal, |state| state.restored = Some(text.to_string()));
}

/// The directory the pane's shell is in, if it is known to be local.
///
/// Reads the shell's real cwd when it runs behind the PTY bridge; otherwise
/// falls back to what the shell reported over OSC 7.
pub fn shell_cwd(terminal: &Terminal) -> Option<String> {
    let from_proc = BRIDGES.with(|map| {
        map.borrow()
            .get(&terminal_key(terminal))
            .and_then(|(handle, _)| handle.shell_cwd())
    });
    from_proc.or_else(|| {
        let uri = terminal.current_directory_uri()?;
        crate::session::local_dir_from_uri(&uri, &glib::host_name())
    })
}

/// Tell the terminal's bridge (if any) to copy VTE's PTY size to the shell now.
fn sync_bridge_size(terminal: &Terminal) {
    BRIDGES.with(|map| {
        if let Some((handle, _)) = map.borrow().get(&terminal_key(terminal)) {
            handle.sync_size();
        }
    });
}

/// Resize the shell as soon as the terminal changes size.
///
/// VTE resizes its own PTY during layout, but the shell sits behind the PTY
/// bridge, which only checks the size when it wakes up (and sleeps while idle).
/// VTE has no size-changed signal, so watch the frame clock's layout phase,
/// which runs after every resize (window, split drag, Ask panel, font change)
/// and not while idle, and nudge the bridge when rows or columns change.
fn install_resize_watch(terminal: &Terminal) {
    let watch: Rc<RefCell<Option<(gtk4::gdk::FrameClock, glib::SignalHandlerId)>>> =
        Rc::new(RefCell::new(None));

    let on_realize = watch.clone();
    terminal.connect_realize(move |terminal| {
        let Some(clock) = terminal.frame_clock() else {
            return;
        };
        let weak = terminal.downgrade();
        let last = Cell::new((0i64, 0i64));
        let id = clock.connect_layout(move |_| {
            let Some(terminal) = weak.upgrade() else {
                return;
            };
            let size = (terminal.row_count(), terminal.column_count());
            if size != last.replace(size) {
                sync_bridge_size(&terminal);
            }
        });
        if let Some((old_clock, old_id)) = on_realize.borrow_mut().replace((clock, id)) {
            old_clock.disconnect(old_id);
        }
    });

    // Moving a pane into a split unrealizes it; drop the handler from the old
    // clock so handlers don't pile up.
    terminal.connect_unrealize(move |_| {
        if let Some((clock, id)) = watch.borrow_mut().take() {
            clock.disconnect(id);
        }
    });
}

fn stop_bridge(terminal: &Terminal) {
    let old = BRIDGES.with(|map| map.borrow_mut().remove(&terminal_key(terminal)));
    if let Some((handle, sink)) = old {
        handle.stop();
        EVENT_SINKS.with(|sinks| sinks.borrow_mut().remove(&sink));
    }
}

fn terminal_key(terminal: &Terminal) -> usize {
    terminal.as_ptr() as usize
}

fn with_copy_state<R>(terminal: &Terminal, f: impl FnOnce(&mut CopyState) -> R) -> R {
    COPY_STATE.with(|map| {
        let mut map = map.borrow_mut();
        let state = map.entry(terminal_key(terminal)).or_default();
        f(state)
    })
}

fn forget_copy_state(terminal: &Terminal) {
    COPY_STATE.with(|map| {
        map.borrow_mut().remove(&terminal_key(terminal));
    });
}

/// Keep selected text available after a running app redraws the screen.
///
/// VTE pauses the PTY while the pointer is down, then applies the queued
/// output on release. That output clears the highlight before Ctrl+Shift+C
/// can run, and apps that turn on mouse tracking never create a VTE selection
/// unless Shift is held. Remember the text as soon as a selection exists, and
/// also remember a plain drag from the cells under the pointer, so an explicit
/// Copy shortly afterwards can still put it on the clipboard.
fn install_copy_handlers(terminal: &Terminal) {
    terminal.connect_selection_changed(|terminal| {
        snapshot_selection(terminal);
    });

    // These controllers live on the terminal, so they hold it weakly: a strong
    // ref would form a cycle that keeps the widget, and its shell, alive after
    // the pane is closed (`destroy` would never run).
    //
    // Widget-relative coordinates. Deny the click so VTE (or the child, when it
    // has mouse tracking) still receives the press.
    let click = GestureClick::new();
    click.set_button(gtk4::gdk::BUTTON_PRIMARY);
    click.set_propagation_phase(PropagationPhase::Capture);
    let weak = terminal.downgrade();
    click.connect_pressed(move |gesture, _n, x, y| {
        if let Some(terminal) = weak.upgrade() {
            begin_drag(&terminal, x, y);
        }
        gesture.set_state(EventSequenceState::Denied);
    });
    let weak = terminal.downgrade();
    click.connect_released(move |_gesture, _n, x, y| {
        if let Some(terminal) = weak.upgrade() {
            end_drag(&terminal, x, y);
        }
    });
    terminal.add_controller(click);

    let motion = EventControllerMotion::new();
    motion.set_propagation_phase(PropagationPhase::Capture);
    let weak = terminal.downgrade();
    motion.connect_motion(move |_controller, x, y| {
        if let Some(terminal) = weak.upgrade() {
            note_drag_motion(&terminal, x, y);
        }
    });
    terminal.add_controller(motion);

    // Denied clicks often skip `released`. Finish from the raw release instead,
    // using the last widget-relative point recorded above.
    let release = EventControllerLegacy::new();
    release.set_propagation_phase(PropagationPhase::Capture);
    let weak = terminal.downgrade();
    release.connect_event(move |_controller, event| {
        if event.event_type() == EventType::ButtonRelease {
            if let Some(button) = event.downcast_ref::<ButtonEvent>() {
                if button.button() == gtk4::gdk::BUTTON_PRIMARY {
                    if let Some(terminal) = weak.upgrade() {
                        end_drag_at_last_point(&terminal);
                    }
                }
            }
        }
        glib::Propagation::Proceed
    });
    terminal.add_controller(release);

    terminal.connect_destroy(|terminal| {
        forget_copy_state(terminal);
        stop_bridge(terminal);
    });
}

fn begin_drag(terminal: &Terminal, x: f64, y: f64) {
    let (col, row) = cell_at(terminal, x, y);
    let selection_at_press = current_selection(terminal);
    with_copy_state(terminal, |state| {
        state.drag = Some(Drag {
            x,
            y,
            last_x: x,
            last_y: y,
            col,
            row,
            moved: false,
            selection_at_press,
        });
    });
}

fn note_drag_motion(terminal: &Terminal, x: f64, y: f64) {
    with_copy_state(terminal, |state| {
        let Some(drag) = state.drag.as_mut() else {
            return;
        };
        drag.last_x = x;
        drag.last_y = y;
        let dx = x - drag.x;
        let dy = y - drag.y;
        if dx * dx + dy * dy >= DRAG_THRESHOLD_PX * DRAG_THRESHOLD_PX {
            drag.moved = true;
        }
    });
}

fn end_drag_at_last_point(terminal: &Terminal) {
    let point = with_copy_state(terminal, |state| {
        state.drag.as_ref().map(|drag| (drag.last_x, drag.last_y))
    });
    let Some((x, y)) = point else {
        return;
    };
    end_drag(terminal, x, y);
}

fn end_drag(terminal: &Terminal, x: f64, y: f64) {
    let drag = with_copy_state(terminal, |state| state.drag.take());
    let Some(drag) = drag else {
        return;
    };
    let dx = x - drag.x;
    let dy = y - drag.y;
    let moved = drag.moved || dx * dx + dy * dy >= DRAG_THRESHOLD_PX * DRAG_THRESHOLD_PX;
    if !moved {
        return;
    }
    // Shift+drag (and a normal shell drag) makes VTE change the selection;
    // selection-changed snapshots that text. A drag that leaves the selection
    // untouched was delivered to the child, so remember the cells under the
    // pointer. Only an explicit Copy puts them on the clipboard: the child may
    // have used the drag for something else (a tmux pane resize, a scrollbar).
    if current_selection(terminal) != drag.selection_at_press {
        return;
    }
    let (col, row) = cell_at(terminal, x, y);
    remember_span(terminal, span_between(drag.col, drag.row, col, row));
}

fn snapshot_selection(terminal: &Terminal) {
    if let Some(text) = current_selection(terminal) {
        remember_text(terminal, text);
    }
}

fn remember_text(terminal: &Terminal, text: String) {
    with_copy_state(terminal, |state| {
        state.last_text = Some((text, std::time::Instant::now()));
    });
}

fn current_selection(terminal: &Terminal) -> Option<String> {
    if !terminal.has_selection() {
        return None;
    }
    let text = terminal.text_selected(Format::Text)?.to_string();
    if text.is_empty() {
        None
    } else {
        Some(text)
    }
}

type CommandFinishedHandler = Rc<dyn Fn(&Terminal, &FinishedCommand)>;

/// Called (on the GTK thread) whenever a foreground command ends in any pane.
pub fn set_command_finished_handler(handler: impl Fn(&Terminal, &FinishedCommand) + 'static) {
    COMMAND_FINISHED.with(|h| *h.borrow_mut() = Some(Rc::new(handler)));
}

fn notify_command_finished(terminal: &Terminal, done: &FinishedCommand) {
    // Clone out first so the handler may itself touch the registry.
    let handler = COMMAND_FINISHED.with(|h| h.borrow().clone());
    if let Some(handler) = handler {
        handler(terminal, done);
    }
}

/// Apply the user's OSC 52 setting to every terminal from now on.
pub fn set_clipboard_policy(policy: ClipboardWrite) {
    CLIPBOARD_POLICY.with(|p| p.set(policy));
}

/// Longest preview of program clipboard text shown in the prompt.
const OSC52_PREVIEW_CHARS: usize = 300;

/// A program sent OSC 52 to set the clipboard. Follow the user's setting.
fn offer_program_clipboard(terminal: &Terminal, text: String) {
    match CLIPBOARD_POLICY.with(Cell::get) {
        ClipboardWrite::Deny => {}
        ClipboardWrite::Allow => publish_clipboard(terminal, &text),
        ClipboardWrite::Ask => {
            let (allowed, prompt_open) = with_copy_state(terminal, |state| {
                if state.osc52_allowed {
                    return (true, false);
                }
                let open = state.osc52_pending.is_some();
                state.osc52_pending = Some(text.clone());
                (false, open)
            });
            if allowed {
                publish_clipboard(terminal, &text);
            } else if !prompt_open {
                prompt_program_clipboard(terminal);
            }
        }
    }
}

fn prompt_program_clipboard(terminal: &Terminal) {
    let Some(text) = with_copy_state(terminal, |state| state.osc52_pending.clone()) else {
        return;
    };
    let window = terminal.root().and_downcast::<gtk4::Window>();
    let dialog = gtk4::AlertDialog::builder()
        .message("Allow a program to copy to the clipboard?")
        .detail(osc52_prompt_detail(&title_from_terminal(terminal), &text))
        .buttons(["Deny", "Allow Once", "Always Allow in This Tab"])
        .cancel_button(0)
        .default_button(1)
        .modal(true)
        .build();
    let weak = terminal.downgrade();
    dialog.choose(window.as_ref(), None::<&gio::Cancellable>, move |choice| {
        let Some(terminal) = weak.upgrade() else {
            return;
        };
        let choice = choice.unwrap_or(0);
        let text = with_copy_state(&terminal, |state| {
            if choice == 2 {
                state.osc52_allowed = true;
            }
            state.osc52_pending.take()
        });
        // The text that arrived last while the prompt was open wins.
        if choice != 0 {
            if let Some(text) = text {
                publish_clipboard(&terminal, &text);
            }
        }
    });
}

/// Body of the OSC 52 prompt: where the request came from and what it holds.
fn osc52_prompt_detail(tab_title: &str, text: &str) -> String {
    let count = text.chars().count();
    let mut preview: String = text.chars().take(OSC52_PREVIEW_CHARS).collect();
    if count > OSC52_PREVIEW_CHARS {
        preview.push('…');
    }
    let noun = if count == 1 {
        "character"
    } else {
        "characters"
    };
    format!(
        "A program in “{tab_title}” wants to put {count} {noun} on your clipboard:\n\n{preview}\n\n\
         You can change this in Settings → Clipboard."
    )
}

fn publish_clipboard(terminal: &Terminal, text: &str) {
    set_clipboard_text(terminal, text);
}

/// The remembered selection, if it is recent. Taken, so a later Copy with
/// nothing selected cannot paste stale text over the user's clipboard.
fn recall_clipboard(terminal: &Terminal) -> Option<String> {
    with_copy_state(terminal, |state| {
        let (text, at) = state.last_text.take()?;
        (at.elapsed() <= RECALL_WINDOW).then_some(text)
    })
}

/// Put `text` on the clipboard (the user's own copy, so no policy applies).
pub fn copy_to_clipboard(terminal: &Terminal, text: &str) {
    set_clipboard_text(terminal, text);
}

fn set_clipboard_text(terminal: &Terminal, text: &str) {
    if text.is_empty() {
        return;
    }
    let terminal = terminal.clone();
    let text = text.to_string();
    // A clipboard write inside the button-release handler is dropped on Wayland.
    glib::idle_add_local_once(move || {
        terminal.display().clipboard().set_text(&text);
    });
}

fn remember_span(terminal: &Terminal, span: TextSpan) {
    // text_range_format wants absolute ring rows. The scrollbar's lower bound is
    // always 0 and does not reveal that origin, so read the visible screen
    // (already clipped to the rows on display) and index it by viewport row.
    let Some(visible) = terminal.text_format(Format::Text) else {
        return;
    };
    let columns = terminal.column_count().max(1) as usize;
    let rows = visual_rows(visible.as_str(), columns);
    let text = extract_span(&rows, &span);
    if text.is_empty() {
        return;
    }
    remember_text(terminal, text);
}

/// Event coordinates are in VTE's content box (CSS padding is outside it on GTK4).
/// The row is a viewport row, matching [`visual_rows`] of [`Terminal::text_format`].
fn cell_at(terminal: &Terminal, x: f64, y: f64) -> (i64, i64) {
    let cw = (terminal.char_width().max(1)) as f64;
    let ch = (terminal.char_height().max(1)) as f64;
    let cols = terminal.column_count().max(1);
    let rows = terminal.row_count().max(1);
    let col = (x / cw).floor() as i64;
    let row = (y / ch).floor() as i64;
    (col.clamp(0, cols - 1), row.clamp(0, rows - 1))
}

/// Terminal cells taken by `ch`, following the locale's `wcwidth` like VTE.
pub fn cell_width(ch: char) -> usize {
    extern "C" {
        fn wcwidth(c: libc::wchar_t) -> libc::c_int;
    }
    let w = unsafe { wcwidth(ch as libc::wchar_t) };
    if w < 0 {
        1
    } else {
        w as usize
    }
}

/// Split VTE's visible-text dump into one string per on-screen row.
///
/// Soft-wrapped rows are a single line wider than `columns` with no newline.
/// Widths are counted in cells, so a double-width character that does not fit
/// at the end of a row starts the next one, as VTE draws it.
/// The dump ends with a newline after the last row; that is not an extra row.
fn visual_rows(text: &str, columns: usize) -> Vec<String> {
    visual_rows_with(text, columns, cell_width)
}

fn visual_rows_with(text: &str, columns: usize, width: impl Fn(char) -> usize) -> Vec<String> {
    let mut logical: Vec<&str> = text.split('\n').collect();
    if text.ends_with('\n') {
        logical.pop();
    }
    let mut rows = Vec::new();
    for line in logical {
        if line.is_empty() || columns == 0 {
            rows.push(line.to_string());
            continue;
        }
        let mut row = String::new();
        let mut used = 0;
        for ch in line.chars() {
            let w = width(ch);
            if used > 0 && used + w > columns {
                rows.push(std::mem::take(&mut row));
                used = 0;
            }
            row.push(ch);
            used += w;
        }
        rows.push(row);
    }
    rows
}

fn extract_span(rows: &[String], span: &TextSpan) -> String {
    extract_span_with(rows, span, cell_width)
}

/// `span` columns are cells; characters are kept when their first cell is in
/// range, and zero-width marks follow the character they attach to.
fn extract_span_with(rows: &[String], span: &TextSpan, width: impl Fn(char) -> usize) -> String {
    if rows.is_empty() || span.start_row > span.end_row {
        return String::new();
    }
    let last = rows.len() as i64 - 1;
    let start_row = span.start_row.clamp(0, last) as usize;
    let end_row = span.end_row.clamp(0, last) as usize;
    let slice = |row: usize, from: i64, to: i64| -> String {
        let mut out = String::new();
        let mut cell = 0i64;
        let mut kept_prev = false;
        for ch in rows[row].chars() {
            let w = width(ch) as i64;
            if w == 0 {
                if kept_prev {
                    out.push(ch);
                }
                continue;
            }
            kept_prev = cell >= from && cell < to;
            if kept_prev {
                out.push(ch);
            }
            cell += w;
        }
        out
    };
    if start_row == end_row {
        return slice(start_row, span.start_col, span.end_col);
    }
    let mut out = slice(start_row, span.start_col, i64::MAX);
    for row in &rows[start_row + 1..end_row] {
        out.push('\n');
        out.push_str(row);
    }
    out.push('\n');
    out.push_str(&slice(end_row, 0, span.end_col));
    out
}

fn span_between(a_col: i64, a_row: i64, b_col: i64, b_row: i64) -> TextSpan {
    let (start_col, start_row, end_col, end_row) = if (a_row, a_col) <= (b_row, b_col) {
        (a_col, a_row, b_col, b_row)
    } else {
        (b_col, b_row, a_col, a_row)
    };
    TextSpan {
        start_row,
        start_col,
        end_row,
        end_col: end_col + 1,
    }
}

pub fn default_title() -> String {
    env::current_dir()
        .ok()
        .map(|p| shorten_path(&p))
        .unwrap_or_else(|| "terminal".into())
}

pub fn title_from_terminal(terminal: &Terminal) -> String {
    terminal
        .window_title()
        .map(|t| t.to_string())
        .filter(|t| !t.is_empty())
        .unwrap_or_else(default_title)
}

fn shorten_path(path: &std::path::Path) -> String {
    if let Some(home) = env::var_os("HOME") {
        if let Ok(stripped) = path.strip_prefix(&home) {
            if stripped.as_os_str().is_empty() {
                return "~".into();
            }
            return format!("~/{}", stripped.display());
        }
    }
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

#[cfg(test)]
mod tests {
    mod leaks {
        use super::super::*;

        /// Runs `until` through the main loop for up to `secs` seconds.
        fn spin_until(secs: u64, until: impl Fn() -> bool) -> bool {
            let end = std::time::Instant::now() + std::time::Duration::from_secs(secs);
            while std::time::Instant::now() < end {
                while glib::MainContext::default().iteration(false) {}
                if until() {
                    return true;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            false
        }

        /// Gone, or a zombie nobody will reap.
        fn process_state(pid: u32) -> Option<char> {
            let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
            stat.rsplit(')').next()?.trim_start().chars().next()
        }

        /// Closing a window with split panes frees every terminal, forgets
        /// everything stored for them, and ends (and reaps) their shells. Needs a
        /// display, so it is skipped without one (run it under xvfb-run).
        #[test]
        fn closing_panes_frees_terminals_and_ends_shells() {
            if std::env::var_os("DISPLAY").is_none()
                && std::env::var_os("WAYLAND_DISPLAY").is_none()
            {
                eprintln!("skipped: no display");
                return;
            }
            gtk4::test_synced(|| {
                let before = registry_sizes();
                let settings = AppSettings::default();
                let spawn = || SpawnOpts {
                    working_directory: None,
                    command: Some("sleep 60".into()),
                };
                let (left, left_node) = create_terminal_with(&settings, spawn());
                let (right, right_node) = create_terminal_with(&settings, spawn());
                let paned = gtk4::Paned::new(gtk4::Orientation::Horizontal);
                paned.set_start_child(Some(&left_node));
                paned.set_end_child(Some(&right_node));
                let window = gtk4::Window::new();
                window.set_child(Some(&paned));
                window.present();

                let pids: Vec<u32> = [&left, &right]
                    .iter()
                    .filter_map(|t| shell_pid(t))
                    .collect();
                assert_eq!(pids.len(), 2, "both panes run behind the bridge");
                assert!(spin_until(30, || pids
                    .iter()
                    .all(|&p| process_state(p) == Some('S'))));
                let after_open = registry_sizes();
                assert!(
                    after_open[..4].iter().zip(before).all(|(a, b)| *a == b + 2),
                    "{after_open:?}"
                );

                let weak = [left.downgrade(), right.downgrade()];
                drop((left, right, left_node, right_node, paned));
                window.destroy();
                drop(window);

                let freed = spin_until(30, || weak.iter().all(|w| w.upgrade().is_none()));
                assert!(freed, "a closed terminal is still alive");
                assert_eq!(
                    registry_sizes(),
                    before,
                    "state left behind for closed terminals"
                );
                let ended = spin_until(30, || pids.iter().all(|&p| process_state(p).is_none()));
                let states: Vec<_> = pids.iter().map(|&p| process_state(p)).collect();
                assert!(
                    ended,
                    "shells still around after closing (state per pid: {states:?})"
                );
            });
        }
    }

    #[test]
    fn zoom_steps_stay_in_range_and_return_to_one() {
        use super::{zoomed_scale, ZOOM_MAX, ZOOM_MIN};
        let mut scale = 1.0;
        for _ in 0..3 {
            scale = zoomed_scale(scale, 1);
        }
        assert!(scale > 1.3);
        for _ in 0..3 {
            scale = zoomed_scale(scale, -1);
        }
        assert_eq!(scale, 1.0);
        assert_eq!(zoomed_scale(1.0, 100), ZOOM_MAX);
        assert_eq!(zoomed_scale(1.0, -100), ZOOM_MIN);
    }

    #[test]
    fn shell_quote_leaves_plain_paths_and_quotes_the_rest() {
        use super::shell_quote;
        assert_eq!(shell_quote("/home/me/notes.txt"), "/home/me/notes.txt");
        assert_eq!(shell_quote("/tmp/my file"), "'/tmp/my file'");
        assert_eq!(shell_quote("/tmp/it's"), "'/tmp/it'\\''s'");
        assert_eq!(shell_quote("/tmp/$HOME;rm"), "'/tmp/$HOME;rm'");
        assert_eq!(shell_quote(""), "''");
    }

    #[test]
    fn dropped_files_become_quoted_paths() {
        use super::dropped_files_text;
        use gtk4::gio;
        let files = [
            gio::File::for_path("/tmp/a b.txt"),
            gio::File::for_path("/tmp/plain"),
        ];
        assert_eq!(dropped_files_text(&files), "'/tmp/a b.txt' /tmp/plain ");
        assert_eq!(dropped_files_text(&[]), "");
    }

    use super::{
        extract_span, extract_span_with, osc52_prompt_detail, span_between, visual_rows,
        visual_rows_with, TextSpan,
    };

    #[test]
    fn osc52_prompt_shows_source_count_and_preview() {
        let detail = osc52_prompt_detail("~/src", "hello");
        assert!(detail.contains("“~/src”"));
        assert!(detail.contains("5 characters"));
        assert!(detail.contains("hello"));
        assert!(!detail.contains('…'));
    }

    #[test]
    fn osc52_prompt_truncates_long_text() {
        let long = "x".repeat(1000);
        let detail = osc52_prompt_detail("tab", &long);
        assert!(detail.contains("1000 characters"));
        assert!(detail.contains(&format!("{}…", "x".repeat(300))));
        assert!(!detail.contains(&"x".repeat(301)));
    }

    /// Locale-independent widths for tests: CJK ideographs are 2 cells,
    /// U+0301 (combining acute) is 0.
    fn test_width(ch: char) -> usize {
        match ch {
            '\u{0301}' => 0,
            '\u{4e00}'..='\u{9fff}' => 2,
            _ => 1,
        }
    }

    #[test]
    fn wide_chars_take_two_cells_when_slicing() {
        let rows = visual_rows_with("\u{65e5}\u{672c}\u{8a9e} hello\n", 80, test_width);
        // Cells: 日=0-1 本=2-3 語=4-5 space=6 hello=7-11.
        let span = span_between(7, 0, 11, 0);
        assert_eq!(extract_span_with(&rows, &span, test_width), "hello");
        let span = span_between(2, 0, 3, 0);
        assert_eq!(extract_span_with(&rows, &span, test_width), "\u{672c}");
    }

    #[test]
    fn wide_chars_wrap_by_cell_width() {
        let rows = visual_rows_with("ab\u{65e5}\u{672c}", 4, test_width);
        assert_eq!(rows, ["ab\u{65e5}", "\u{672c}"]);
        let rows = visual_rows_with("abc\u{65e5}", 4, test_width);
        assert_eq!(rows, ["abc", "\u{65e5}"]);
    }

    #[test]
    fn combining_marks_follow_their_base() {
        let rows = visual_rows_with("xe\u{0301}y\n", 80, test_width);
        let span = span_between(1, 0, 1, 0);
        assert_eq!(extract_span_with(&rows, &span, test_width), "e\u{0301}");
    }

    #[test]
    fn span_between_orders_endpoints_and_includes_the_last_cell() {
        let span = span_between(1, 2, 4, 2);
        assert_eq!(span.start_row, 2);
        assert_eq!(span.start_col, 1);
        assert_eq!(span.end_row, 2);
        assert_eq!(span.end_col, 5);
    }

    #[test]
    fn span_between_accepts_a_backwards_drag() {
        let span = span_between(8, 6, 1, 3);
        assert_eq!(span.start_row, 3);
        assert_eq!(span.start_col, 1);
        assert_eq!(span.end_row, 6);
        assert_eq!(span.end_col, 9);
    }

    #[test]
    fn span_between_covers_a_single_cell() {
        let span = span_between(4, 7, 4, 7);
        assert_eq!(span.start_row, 7);
        assert_eq!(span.start_col, 4);
        assert_eq!(span.end_row, 7);
        assert_eq!(span.end_col, 5);
    }

    #[test]
    fn visual_rows_drop_the_trailing_newline_and_split_soft_wraps() {
        let rows = visual_rows("hello\nworld\n", 80);
        assert_eq!(rows, ["hello", "world"]);
        let wrapped = visual_rows("abcdefghij", 4);
        assert_eq!(wrapped, ["abcd", "efgh", "ij"]);
    }

    #[test]
    fn extract_span_reads_a_viewport_slice() {
        let rows = visual_rows("COPYTARGET_ABC\nsecond line\n", 80);
        let span = TextSpan {
            start_row: 0,
            start_col: 0,
            end_row: 0,
            end_col: 11,
        };
        assert_eq!(extract_span(&rows, &span), "COPYTARGET_");
        let span = span_between(0, 0, 5, 1);
        assert_eq!(extract_span(&rows, &span), "COPYTARGET_ABC\nsecond");
    }
}
