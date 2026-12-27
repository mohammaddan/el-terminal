//! Command lines in a pane's scrollback: jumping between them, and the thin
//! line drawn above each one.
//!
//! Each time you press Enter while the shell (not a program it started) owns
//! the terminal, the cursor's line is remembered as a command line, so this
//! works in any shell without integration scripts. Ctrl+Shift+Up/Down then
//! scroll to the previous/next one.
//!
//! Two VTE details shape this:
//! - Cursor and text positions are absolute row numbers, but the scroll
//!   adjustment counts from the oldest row VTE still holds. That offset grows
//!   when old scrollback is trimmed or `clear` drops it, and VTE doesn't expose
//!   it. `cursor row + 1 - upper` never overestimates it and is exact while
//!   the cursor is on the bottom row (as it is at a prompt after any output),
//!   so a running maximum of it follows the offset. While the view is at the
//!   bottom, `calibrate` measures it exactly, which also covers a cursor near
//!   the top after `clear` or Ctrl+L.
//! - Changing the width re-wraps long lines, which renumbers rows. Each mark
//!   keeps its line's text and is found again by that text when it no longer
//!   matches its row.

use crate::shell_hooks::CommandResult;
use crate::terminal_tab;
use gtk4::cairo;
use gtk4::gdk::{Key, ModifierType, RGBA};
use gtk4::glib;
use gtk4::prelude::*;
use gtk4::{DrawingArea, EventControllerKey};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;
use vte4::prelude::*;
use vte4::{Format, Terminal};

/// Oldest marks are dropped beyond this many per pane.
const MAX_MARKS: usize = 2000;
/// Rows of context kept above a command line when jumping to it, so the first
/// line of a two-line prompt stays in view.
const CONTEXT_ROWS: i64 = 1;
/// Space left at both ends of a separator, so it doesn't touch the divider
/// between split panes.
const LINE_INSET: f64 = 10.0;
/// Size of a line's label against the row height, and the room before it.
const LABEL_SCALE: f64 = 0.62;
const LABEL_SPACE: f64 = 8.0;
/// Longest wrapped command line followed back to its first row.
const MAX_WRAPPED_ROWS: i64 = 100;
/// Wait for a resize to settle this long before finding marks again, since
/// that reads the whole scrollback.
const REANCHOR_DELAY: Duration = Duration::from_millis(200);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Previous,
    Next,
}

#[derive(Clone, Debug, PartialEq)]
struct Mark {
    /// Absolute VTE row of the command line.
    row: i64,
    /// The row's text when marked, to check and recover the position.
    text: String,
    /// Terminal width when marked; a full-width text may have wrapped.
    columns: i64,
    /// Rows of prompt above the command line (1 for a two-line prompt).
    prompt_rows: i64,
    /// The command as typed, when the shell reported it.
    typed: Option<String>,
    /// How the command ended, once it has.
    result: Option<CommandResult>,
    /// How the last command before the next mark ended: this one, or one typed
    /// ahead while it ran, which has no mark.
    closing: Option<CommandResult>,
}

impl Mark {
    /// First row of the prompt this command was typed at.
    fn top(&self) -> i64 {
        self.row - self.prompt_rows
    }

    fn failed(&self) -> bool {
        self.result.is_some_and(|result| result.failed())
    }

    fn finish(&mut self, result: CommandResult) {
        // A bare time can come just before the first status.
        if self.result.is_none_or(|old| old.status.is_none()) {
            self.result = Some(result);
        }
        self.closing = Some(result);
    }
}

#[derive(Default)]
struct PaneMarks {
    /// Ordered by row, oldest first.
    marks: Vec<Mark>,
    /// Best known absolute row of scroll position 0.
    offset: i64,
    /// Width the offset was measured at; a change re-wraps and renumbers.
    columns: i64,
    /// The last line Enter was pressed on, to recognise continuation lines.
    last_entered: Option<Entered>,
    /// Text left of the cursor when the newest mark was made, until its final
    /// text is known (see `settle`).
    settling: Option<String>,
    /// Overlay that draws the separators, and where (pixels from its top).
    area: glib::WeakRef<DrawingArea>,
    lines: Rc<RefCell<Vec<Line>>>,
    /// The shell reports how its commands end.
    reports: bool,
    reanchor_timer: Option<glib::SourceId>,
    /// Absolute row last right-clicked, for the context menu's actions.
    clicked_row: Option<i64>,
}

/// A separator to draw, and what it says about the command above it.
#[derive(Clone, Debug, PartialEq)]
struct Line {
    /// Pixels from the top of the overlay.
    y: i32,
    failed: bool,
    /// Time and exit status; empty when there is nothing to say.
    label: String,
    /// The label sits in a blank row of its own, not over the output's end.
    in_gap: bool,
}

#[derive(Clone, Copy)]
struct Entered {
    /// Last row of the line.
    end: i64,
    /// The command's own prompt looks like a continuation prompt (`> `), so
    /// that look says nothing about the lines after it.
    ambiguous: bool,
}

thread_local! {
    static SEPARATORS: Cell<bool> = const { Cell::new(true) };
    static RESULTS: Cell<bool> = const { Cell::new(true) };
    static MARKS: RefCell<HashMap<usize, PaneMarks>> = RefCell::new(HashMap::new());
}

fn key(terminal: &Terminal) -> usize {
    terminal.as_ptr() as usize
}

fn with_marks<R>(terminal: &Terminal, f: impl FnOnce(&mut PaneMarks) -> R) -> R {
    MARKS.with(|map| f(map.borrow_mut().entry(key(terminal)).or_default()))
}

/// Start marking command lines in this pane.
pub fn install(terminal: &Terminal) {
    terminal.connect_contents_changed(refresh);
    terminal.connect_char_size_changed(|terminal, _, _| refresh(terminal));
    if let Some(adjustment) = terminal.vadjustment() {
        let weak = terminal.downgrade();
        adjustment.connect_value_changed(move |_| {
            if let Some(terminal) = weak.upgrade() {
                refresh(&terminal);
            }
        });
        let weak = terminal.downgrade();
        adjustment.connect_changed(move |_| {
            if let Some(terminal) = weak.upgrade() {
                refresh(&terminal);
            }
        });
    }

    let enter = EventControllerKey::new();
    enter.set_propagation_phase(gtk4::PropagationPhase::Capture);
    let weak = terminal.downgrade();
    enter.connect_key_pressed(move |_, key, _code, mods| {
        let plain = !mods.intersects(ModifierType::CONTROL_MASK | ModifierType::ALT_MASK);
        // An abandoned line (Ctrl+C) stays on screen as a section of its own.
        let abandon = mods.contains(ModifierType::CONTROL_MASK)
            && !mods.intersects(ModifierType::SHIFT_MASK | ModifierType::ALT_MASK)
            && key == Key::c;
        if abandon || (plain && (key == Key::Return || key == Key::KP_Enter)) {
            if let Some(terminal) = weak.upgrade() {
                record(&terminal);
            }
        }
        glib::Propagation::Proceed
    });
    terminal.add_controller(enter);

    terminal.connect_destroy(|terminal| {
        let pane = MARKS.with(|map| map.borrow_mut().remove(&key(terminal)));
        if let Some(timer) = pane.and_then(|pane| pane.reanchor_timer) {
            timer.remove();
        }
    });
}

/// How many panes have marks stored (for leak tests).
#[cfg(test)]
pub fn pane_count() -> usize {
    MARKS.with(|map| map.borrow().len())
}

/// Longest output sent with an explained command; the end is kept.
pub const EXPLAIN_MAX_CHARS: usize = 6000;

/// The most recent command line and its output (so far, if it is still
/// running), as shown on screen. The command line includes the prompt.
/// Output past `max_chars` is cut from the start.
pub fn last_command(terminal: &Terminal, max_chars: usize) -> Option<(String, String)> {
    command_at(terminal, None, max_chars)
}

/// Like `last_command`, for the command whose section was last right-clicked.
pub fn clicked_command(terminal: &Terminal, max_chars: usize) -> Option<(String, String)> {
    let row = with_marks(terminal, |pane| pane.clicked_row)?;
    command_at(terminal, Some(row), max_chars)
}

/// Like `last_command`, for the newest command that failed.
pub fn failed_command(terminal: &Terminal, max_chars: usize) -> Option<(String, String)> {
    let row = with_marks(terminal, |pane| {
        let failed = pane.marks.iter().rfind(|mark| mark.failed())?;
        Some(failed.row)
    })?;
    command_at(terminal, Some(row), max_chars)
}

impl PaneMarks {
    /// The entered line was complete, so the next one is a new command even at
    /// a prompt that looks like a continuation, such as `name> `.
    fn command_ran(&mut self) {
        if let Some(last) = &mut self.last_entered {
            last.ambiguous = true;
        }
    }
}

/// The shell reported the command it is starting. One typed ahead has no mark
/// of its own and is dropped.
pub fn set_typed(terminal: &Terminal, command: String) {
    with_marks(terminal, |pane| {
        pane.reports = true;
        pane.command_ran();
        if let Some(mark) = pane.marks.last_mut() {
            mark.typed.get_or_insert(command);
        }
    });
}

/// Just the command typed at a prompt, without the prompt: the one last
/// right-clicked, or the newest. `None` where the shell reports commands but
/// didn't report this one: nothing ran there, or it has several lines.
pub fn typed_command(terminal: &Terminal, clicked: bool) -> Option<String> {
    let (row, reports) = with_marks(terminal, |pane| {
        let row = if clicked {
            pane.clicked_row
        } else {
            // Not an empty or abandoned line entered since.
            pane.marks
                .iter()
                .rfind(|mark| mark.typed.is_some() || mark.result.is_some())
                .map(|mark| mark.row)
        };
        (row, pane.reports)
    });
    if row.is_none() && (clicked || reports) {
        return None;
    }
    let (start, end, typed) = section_at(terminal, row)?;
    if reports && typed.is_none() {
        return None;
    }
    let (text, _) =
        terminal.text_range_format(Format::Text, start, 0, end, terminal.column_count());
    let (line, _) = split_command(&text?, 0);
    Some(match typed {
        Some(typed) if shows(&line, &typed) => typed.trim().to_string(),
        _ => without_prompt(&line).to_string(),
    })
}

/// Whether `typed` is all of the command on this line. It isn't when the shell
/// reported another command, such as bash with one kept out of its history.
fn shows(line: &str, typed: &str) -> bool {
    let typed = typed.trim();
    !typed.is_empty()
        && line.match_indices(typed).any(|(at, _)| {
            let (before, after) = (&line[..at], &line[at + typed.len()..]);
            // Only a prompt before it, and nothing or zsh's right-hand prompt
            // after it.
            !before.ends_with(char::is_alphanumeric)
                && (after.is_empty() || after.starts_with("  "))
        })
}

/// A guess for shells that don't report the command: what follows the first
/// thing that looks like the end of a prompt.
fn without_prompt(line: &str) -> &str {
    ["$ ", "# ", "% ", "> ", "❯ "]
        .iter()
        .filter_map(|end| line.find(end).map(|at| at + end.len()))
        .min()
        .map_or(line, |at| &line[at..])
        .trim()
}

/// A command ended: the newest one marked, or one typed ahead after it.
pub fn finish(terminal: &Terminal, result: CommandResult) {
    let changed = with_marks(terminal, |pane| {
        // Where the shell reports results, a bare time only repeats one, and
        // could come late enough to land on the next command.
        pane.reports |= result.status.is_some();
        pane.command_ran();
        if pane.reports && result.status.is_none() {
            return false;
        }
        let Some(mark) = pane.marks.last_mut() else {
            return false;
        };
        mark.finish(result);
        true
    });
    if changed {
        refresh(terminal);
    }
}

/// Remember which row a right-click at `y` (pixels from the terminal's top) hit.
pub fn remember_click(terminal: &Terminal, y: f64) {
    let Some(adjustment) = terminal.vadjustment() else {
        return;
    };
    let height = terminal.char_height().max(1) as f64;
    with_marks(terminal, |pane| {
        if terminal_tab::shell_has_foreground(terminal) {
            sample_offset(terminal, pane);
        }
        let row = pane.offset + adjustment.value().floor() as i64 + (y / height).floor() as i64;
        pane.clicked_row = Some(row);
    });
}

/// The command whose section holds `row` (the newest one when `None`), and its
/// output up to the next prompt or the cursor.
fn command_at(terminal: &Terminal, row: Option<i64>, max_chars: usize) -> Option<(String, String)> {
    let (start, end, _) = section_at(terminal, row)?;
    let (text, _) =
        terminal.text_range_format(Format::Text, start, 0, end, terminal.column_count());
    Some(split_command(&text?, max_chars))
}

/// First and last row of that section, and the command if the shell reported it.
fn section_at(terminal: &Terminal, row: Option<i64>) -> Option<(i64, i64, Option<String>)> {
    let at_prompt = terminal_tab::shell_has_foreground(terminal);
    let (_, cursor_row) = terminal.cursor_position();
    let columns = terminal.column_count();
    with_marks(terminal, |pane| {
        // At a prompt the last command ends where that prompt starts.
        let last = if at_prompt {
            line_start(terminal, pane, cursor_row) - terminal_tab::prompt_lines(terminal)
        } else {
            cursor_row
        };
        let valid: Vec<&Mark> = pane
            .marks
            .iter()
            .filter(|mark| mark.row >= pane.offset && mark.row <= last)
            .filter(|mark| same_line(&row_text(terminal, mark.row), columns, mark))
            .collect();
        let index = match row {
            None => valid.len().checked_sub(1)?,
            // A click on a prompt's first line belongs to that command.
            Some(row) => valid.iter().rposition(|mark| mark.top() <= row)?,
        };
        let end = valid.get(index + 1).map_or(last, |next| next.top() - 1);
        Some((valid[index].row, end, valid[index].typed.clone()))
    })
}

/// Split a block of screen text into its first line (the command) and the
/// rest (the output), keeping only the end of output past `max_chars`.
fn split_command(text: &str, max_chars: usize) -> (String, String) {
    let text = text.trim_end();
    let (command, output) = text.split_once('\n').unwrap_or((text, ""));
    let output = output.trim_matches('\n');
    let chars = output.chars().count();
    let output = if chars > max_chars {
        let tail: String = output.chars().skip(chars - max_chars).collect();
        format!("[…earlier output cut…]\n{tail}")
    } else {
        output.to_string()
    };
    (command.trim_end().to_string(), output)
}

/// Turn the separator lines on or off. Call `refresh` on open panes after.
pub fn set_separators(enabled: bool) {
    SEPARATORS.with(|s| s.set(enabled));
    crate::pty_bridge::set_prompt_gaps(enabled);
}

/// Turn the command times and results on or off, for the lines and for the
/// shells started from now on.
pub fn set_results(enabled: bool) {
    RESULTS.with(|r| r.set(enabled));
    crate::shell_hooks::set_enabled(enabled);
}

/// The click-through layer that draws this pane's separators, to be put over
/// the terminal.
pub fn separator_layer(terminal: &Terminal) -> DrawingArea {
    let area = DrawingArea::new();
    area.add_css_class("prompt-separators");
    area.set_can_target(false);
    let lines = with_marks(terminal, |pane| {
        pane.area = area.downgrade();
        pane.lines.clone()
    });
    let weak = terminal.downgrade();
    area.set_draw_func(move |area, cr, width, _height| {
        let Some(terminal) = weak.upgrade() else {
            return;
        };
        let plain = area.color();
        let failed = named_color(area, "danger").unwrap_or(plain);
        let muted = named_color(area, "fg_muted").unwrap_or(plain);
        let set_color = |color: &RGBA| {
            cr.set_source_rgba(
                color.red().into(),
                color.green().into(),
                color.blue().into(),
                color.alpha().into(),
            );
        };
        let row_height = terminal.char_height() as f64;
        let family = terminal.font().and_then(|font| font.family());
        cr.select_font_face(
            family.as_deref().unwrap_or("monospace"),
            cairo::FontSlant::Normal,
            cairo::FontWeight::Normal,
        );
        cr.set_font_size(row_height * LABEL_SCALE);
        let right = f64::from(width) - LINE_INSET;
        for line in lines.borrow().iter() {
            let y = f64::from(line.y);
            let mut end = right;
            if !line.label.is_empty() {
                if let Ok(extents) = cr.text_extents(&line.label) {
                    let x = right - extents.x_advance();
                    let baseline = if line.in_gap {
                        // Centered on the line, which stops before it.
                        end = x - LABEL_SPACE;
                        y + 0.5 - extents.y_bearing() / 2.0
                    } else {
                        y - row_height * 0.25
                    };
                    set_color(if line.failed { &failed } else { &muted });
                    cr.move_to(x, baseline);
                    let _ = cr.show_text(&line.label);
                }
            }
            set_color(if line.failed { &failed } else { &plain });
            cr.rectangle(LINE_INSET, y, (end - LINE_INSET).max(0.0), 1.0);
            let _ = cr.fill();
        }
    });
    let weak = terminal.downgrade();
    area.connect_resize(move |_, _, _| {
        if let Some(terminal) = weak.upgrade() {
            refresh(&terminal);
        }
    });
    area
}

/// A color the theme defines by name.
#[allow(deprecated)] // GTK has no newer way to read one.
fn named_color(widget: &DrawingArea, name: &str) -> Option<RGBA> {
    widget.style_context().lookup_color(name)
}

/// Bring the offset and the separators up to date with the terminal. Redraws
/// only when a line moved, so streaming output costs no extra painting.
pub fn refresh(terminal: &Terminal) {
    let at_prompt = terminal_tab::shell_has_foreground(terminal);
    let (area, rewrapped) = with_marks(terminal, |pane| {
        let rewrapped = at_prompt && sample_offset(terminal, pane) && !pane.marks.is_empty();
        settle(terminal, pane);
        let Some(area) = pane.area.upgrade() else {
            return (None, rewrapped);
        };
        let lines = if SEPARATORS.with(Cell::get) {
            separator_positions(terminal, pane, &area, at_prompt)
        } else {
            Vec::new()
        };
        let moved = *pane.lines.borrow() != lines;
        *pane.lines.borrow_mut() = lines;
        (moved.then_some(area), rewrapped)
    });
    if let Some(area) = area {
        area.queue_draw();
    }
    if rewrapped {
        schedule_reanchor(terminal);
    }
}

/// Shells redraw the line once Enter is pressed, for example to remove a grey
/// autosuggestion. When the cursor has left the newest mark's line, take its
/// text again, provided it still starts with what was typed.
fn settle(terminal: &Terminal, pane: &mut PaneMarks) {
    let (Some(typed), Some(last)) = (&pane.settling, pane.last_entered) else {
        return;
    };
    if terminal.cursor_position().1 <= last.end {
        return;
    }
    if let Some(mark) = pane.marks.last_mut() {
        let text = row_text(terminal, mark.row);
        if !text.is_empty() && text.starts_with(typed.as_str()) {
            mark.text = text;
        }
    }
    pane.settling = None;
}

fn schedule_reanchor(terminal: &Terminal) {
    let weak = terminal.downgrade();
    let timer = glib::timeout_add_local_once(REANCHOR_DELAY, move || {
        let Some(terminal) = weak.upgrade() else {
            return;
        };
        with_marks(&terminal, |pane| {
            pane.reanchor_timer = None;
            reanchor(&terminal, pane);
        });
        refresh(&terminal);
    });
    let old = with_marks(terminal, |pane| pane.reanchor_timer.replace(timer));
    if let Some(old) = old {
        old.remove();
    }
}

/// The lines above the command lines in view, within `area`: the marked ones
/// plus the prompt being typed at. Each tells how the command before it ended.
fn separator_positions(
    terminal: &Terminal,
    pane: &PaneMarks,
    area: &DrawingArea,
    at_prompt: bool,
) -> Vec<Line> {
    let Some(adjustment) = terminal.vadjustment() else {
        return Vec::new();
    };
    let Some(origin) = terminal.compute_point(area, &gtk4::graphene::Point::new(0.0, 0.0)) else {
        return Vec::new();
    };
    let columns = terminal.column_count();
    let first = pane.offset + adjustment.value().floor() as i64;
    let last = first + terminal.row_count();
    let marked: Vec<&Mark> = pane
        .marks
        .iter()
        .filter(|mark| (first..=last).contains(&mark.row))
        .filter(|mark| same_line(&row_text(terminal, mark.row), columns, mark))
        .collect();
    let newest = marked.last().map(|mark| mark.row);
    let mut rows: Vec<i64> = marked.iter().map(|mark| mark.top()).collect();
    if at_prompt {
        let (_, cursor_row) = terminal.cursor_position();
        let row = line_start(terminal, pane, cursor_row);
        let text = row_text(terminal, row);
        if !text.trim().is_empty()
            && !is_continuation(pane.last_entered, row, &text)
            && newest.is_none_or(|newest| newest < row)
        {
            rows.push(row - (terminal_tab::prompt_lines(terminal) - 1));
        }
    }
    let top = pane.offset as f64 + adjustment.value();
    let height = terminal.char_height() as f64;
    let results = RESULTS.with(Cell::get);
    rows.into_iter()
        // Nothing in view above the top row to separate it from.
        .filter(|&row| row as f64 > top)
        .map(|row| {
            // A blank row above the prompt becomes the line's margins.
            let gap = row_text(terminal, row - 1).trim().is_empty();
            let line = row as f64 - top - if gap { 0.5 } else { 0.0 };
            let y = (f64::from(origin.y()) + line * height).round() as i32;
            // It may have scrolled out of view, so look at every mark.
            let ended = pane.marks.iter().rfind(|mark| mark.row < row);
            let result = ended.and_then(|mark| mark.closing).filter(|_| results);
            let mut label = result.map(|result| result.label()).unwrap_or_default();
            if !gap && !row_end_is_blank(terminal, row - 1, label.chars().count() as i64 + 2) {
                label.clear();
            }
            Line {
                y,
                failed: result.is_some_and(|result| result.failed()),
                label,
                in_gap: gap,
            }
        })
        .collect()
}

/// Whether the last `cells` cells of a row show nothing.
fn row_end_is_blank(terminal: &Terminal, row: i64, cells: i64) -> bool {
    let columns = terminal.column_count();
    let from = columns - cells;
    if from <= 0 {
        return false;
    }
    let (text, _) = terminal.text_range_format(Format::Text, row, from, row, columns);
    text.is_none_or(|text| text.trim().is_empty())
}

/// First row of the wrapped line that `row` is part of.
fn line_start(terminal: &Terminal, pane: &PaneMarks, row: i64) -> i64 {
    let columns = terminal.column_count();
    let mut start = row;
    while start > pane.offset && row - start < MAX_WRAPPED_ROWS {
        if row_text(terminal, start - 1).is_empty() {
            break;
        }
        // VTE puts a newline between rows unless the first one wrapped.
        let (text, _) = terminal.text_range_format(Format::Text, start - 1, 0, start, columns);
        if text.is_none_or(|text| text.trim_end_matches('\n').contains('\n')) {
            break;
        }
        start -= 1;
    }
    start
}

/// Whether `text` at `row` continues the command entered just above it: a
/// shell's secondary prompt (`> `, zsh's `for> `) directly below that line.
fn is_continuation(last: Option<Entered>, row: i64, text: &str) -> bool {
    last.is_some_and(|last| !last.ambiguous && row == last.end + 1) && looks_like_continuation(text)
}

fn looks_like_continuation(text: &str) -> bool {
    text.split_once('>').is_some_and(|(before, after)| {
        before.chars().all(|c| c.is_ascii_lowercase() || c == ' ')
            && (after.is_empty() || after.starts_with(' '))
    })
}

/// Scroll to the previous or next command line. False when there is none.
pub fn jump(terminal: &Terminal, direction: Direction) -> bool {
    jump_among(terminal, direction, |_| true)
}

/// Scroll up to the nearest command that failed. False when there is none.
pub fn jump_to_failure(terminal: &Terminal) -> bool {
    jump_among(terminal, Direction::Previous, Mark::failed)
}

fn jump_among(terminal: &Terminal, direction: Direction, wanted: impl Fn(&Mark) -> bool) -> bool {
    let Some(adjustment) = terminal.vadjustment() else {
        return false;
    };
    let shell_foreground = terminal_tab::shell_has_foreground(terminal);
    let tops = with_marks(terminal, |pane| {
        if shell_foreground {
            sample_offset(terminal, pane);
        }
        let offset = pane.offset;
        pane.marks.retain(|mark| mark.row >= offset);
        let columns = terminal.column_count();
        let moved = pane
            .marks
            .iter()
            .any(|mark| !same_line(&row_text(terminal, mark.row), columns, mark));
        if moved {
            reanchor(terminal, pane);
        }
        pane.marks
            .iter()
            .filter(|mark| wanted(mark))
            .map(|mark| mark.top() - pane.offset)
            .collect::<Vec<_>>()
    });
    let max_top = (adjustment.upper() - adjustment.page_size())
        .max(0.0)
        .round() as i64;
    let current = adjustment.value().round() as i64;
    match jump_target(&tops, current, max_top, direction) {
        Some(top) => {
            adjustment.set_value(top as f64);
            true
        }
        None => false,
    }
}

/// Remember the line at the cursor as a command being entered.
pub fn record(terminal: &Terminal) {
    if !terminal_tab::shell_has_foreground(terminal) {
        return;
    }
    let (cursor_column, cursor_row) = terminal.cursor_position();
    let columns = terminal.column_count();
    with_marks(terminal, |pane| {
        sample_offset(terminal, pane);
        let row = line_start(terminal, pane, cursor_row);
        let text = row_text(terminal, row);
        if text.trim().is_empty() {
            return;
        }
        if is_continuation(pane.last_entered, row, &text) {
            if let Some(last) = &mut pane.last_entered {
                last.end = cursor_row;
            }
            return;
        }
        pane.settling = if row == cursor_row {
            let (typed, _) = terminal.text_range_format(Format::Text, row, 0, row, cursor_column);
            typed.map(|typed| typed.trim_end().to_string())
        } else {
            Some(text.clone())
        };
        pane.last_entered = Some(Entered {
            end: cursor_row,
            ambiguous: looks_like_continuation(&text),
        });
        // Marks from before a re-wrap are renumbered when next needed; never
        // keep one at or below the new row, which only grows.
        pane.marks.retain(|mark| mark.row < row);
        let prompt_rows = terminal_tab::prompt_lines(terminal) - 1;
        pane.marks.push(Mark {
            row,
            text,
            columns,
            prompt_rows,
            typed: None,
            result: None,
            closing: None,
        });
        if pane.marks.len() > MAX_MARKS {
            let extra = pane.marks.len() - MAX_MARKS;
            pane.marks.drain(..extra);
        }
    });
}

/// The absolute row at scroll position 0, as well as it is known: exact
/// while the view is at the bottom.
pub fn row_offset(terminal: &Terminal) -> i64 {
    let shell_foreground = terminal_tab::shell_has_foreground(terminal);
    with_marks(terminal, |pane| {
        if shell_foreground {
            sample_offset(terminal, pane);
        }
        let (_, cursor_row) = terminal.cursor_position();
        terminal
            .vadjustment()
            .and_then(|adjustment| calibrate(terminal, &adjustment, cursor_row, pane.offset))
            .unwrap_or(pane.offset)
    })
}

/// Update the scroll offset estimate. Call only while the shell owns the
/// terminal: a full-screen program's screen says nothing about scrollback.
/// True when the width changed, which moves every mark.
fn sample_offset(terminal: &Terminal, pane: &mut PaneMarks) -> bool {
    let Some(adjustment) = terminal.vadjustment() else {
        return false;
    };
    let (_, cursor_row) = terminal.cursor_position();
    let estimate = offset_estimate(cursor_row, adjustment.upper());
    let columns = terminal.column_count();
    let rewrapped = columns != pane.columns;
    if rewrapped {
        // Re-wrapping renumbers rows, so the old maximum no longer holds.
        pane.columns = columns;
        pane.offset = estimate;
    } else {
        pane.offset = pane.offset.max(estimate);
    }
    if let Some(exact) = calibrate(terminal, &adjustment, cursor_row, pane.offset) {
        pane.offset = exact;
    }
    rewrapped
}

/// The exact offset, while the view is at the bottom: finds which absolute
/// rows hold the text now shown. (VTE's lookups by pixel would be more direct,
/// but they crash when used between a scroll and the next repaint.)
fn calibrate(
    terminal: &Terminal,
    adjustment: &gtk4::Adjustment,
    cursor_row: i64,
    likely: i64,
) -> Option<i64> {
    let value = adjustment.value();
    let bottom = (adjustment.upper() - adjustment.page_size()).max(0.0);
    if value.fract() != 0.0 || value < bottom {
        return None;
    }
    let value = value as i64;
    let rows = terminal.row_count();
    let columns = terminal.column_count();
    let shown = terminal.text_format(Format::Text)?;
    let shown = shown.trim_end();
    if shown.trim().is_empty() {
        return None;
    }
    let is_top = |top: i64| {
        let (text, _) = terminal.text_range_format(Format::Text, top, 0, top + rows - 1, columns);
        text.is_some_and(|text| text.trim_end() == shown)
    };
    // The cursor is on screen, so the top row is at most a screen above it.
    let candidates = (cursor_row - rows + 1).max(0)..=cursor_row;
    let guess = likely + value;
    let top = if candidates.contains(&guess) && is_top(guess) {
        guess
    } else {
        candidates.into_iter().find(|&top| is_top(top))?
    };
    (top >= value).then_some(top - value)
}

fn offset_estimate(cursor_row: i64, upper: f64) -> i64 {
    (cursor_row + 1 - upper.round() as i64).max(0)
}

/// Find each mark's row again by its text, newest first, searching upward
/// from the cursor so repeated commands keep their order. Marks whose text is
/// gone (cleared, trimmed) are dropped.
fn reanchor(terminal: &Terminal, pane: &mut PaneMarks) {
    let (_, cursor_row) = terminal.cursor_position();
    let top = pane.offset;
    let columns = terminal.column_count();
    let rows: Vec<String> = (top..=cursor_row)
        .map(|row| row_text(terminal, row))
        .collect();
    pane.marks = reanchor_rows(&pane.marks, &rows, top, columns);
}

fn reanchor_rows(marks: &[Mark], rows: &[String], top: i64, columns: i64) -> Vec<Mark> {
    let mut found = Vec::new();
    let mut below = rows.len();
    for mark in marks.iter().rev() {
        if let Some(index) = rows[..below]
            .iter()
            .rposition(|text| same_line(text, columns, mark))
        {
            found.push(Mark {
                row: top + index as i64,
                ..mark.clone()
            });
            below = index;
        }
    }
    found.reverse();
    found
}

/// Whether `text`, a row at the current width, is the mark's line. A row
/// that filled the width when marked (or now) may have been re-wrapped, so
/// one being the start of the other also counts.
fn same_line(text: &str, columns: i64, mark: &Mark) -> bool {
    if text.is_empty() || mark.text.is_empty() {
        return false;
    }
    if text == mark.text {
        return true;
    }
    let mark_full = mark.text.chars().count() as i64 >= mark.columns;
    let text_full = text.chars().count() as i64 >= columns;
    (mark_full && text.starts_with(&mark.text)) || (text_full && mark.text.starts_with(text))
}

fn row_text(terminal: &Terminal, row: i64) -> String {
    let (text, _) = terminal.text_range_format(Format::Text, row, 0, row, terminal.column_count());
    text.map(|text| text.trim_end().to_string())
        .unwrap_or_default()
}

/// Where to scroll: `tops` are the marks' rows in scroll units (ascending),
/// `current` the scroll position, `max_top` the bottom. Previous goes to the
/// nearest mark above the view's top; Next to the nearest below it, then to
/// the bottom.
fn jump_target(tops: &[i64], current: i64, max_top: i64, direction: Direction) -> Option<i64> {
    let targets = tops
        .iter()
        .map(|row| (row - CONTEXT_ROWS).clamp(0, max_top));
    match direction {
        Direction::Previous => targets.filter(|&top| top < current).max(),
        Direction::Next => targets
            .filter(|&top| top > current)
            .min()
            .or((current < max_top).then_some(max_top)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mark(row: i64, text: &str) -> Mark {
        Mark {
            row,
            text: text.to_string(),
            columns: 80,
            prompt_rows: 0,
            typed: None,
            result: None,
            closing: None,
        }
    }

    #[test]
    fn previous_and_next_walk_the_marks_then_return_to_the_bottom() {
        let tops = [10, 50, 90];
        // At the bottom (max_top 200): previous is the newest mark.
        assert_eq!(jump_target(&tops, 200, 200, Direction::Previous), Some(89));
        assert_eq!(jump_target(&tops, 89, 200, Direction::Previous), Some(49));
        assert_eq!(jump_target(&tops, 9, 200, Direction::Previous), None);
        assert_eq!(jump_target(&tops, 9, 200, Direction::Next), Some(49));
        assert_eq!(jump_target(&tops, 89, 200, Direction::Next), Some(200));
        assert_eq!(jump_target(&tops, 200, 200, Direction::Next), None);
    }

    #[test]
    fn a_line_after_a_command_ran_is_not_a_continuation() {
        let mut pane = PaneMarks {
            last_entered: Some(Entered {
                end: 4,
                ambiguous: false,
            }),
            ..PaneMarks::default()
        };
        assert!(is_continuation(pane.last_entered, 5, "smoke> echo hi"));
        pane.command_ran();
        assert!(!is_continuation(pane.last_entered, 5, "smoke> echo hi"));
    }

    #[test]
    fn a_reported_command_must_be_on_the_line() {
        assert!(shows("➜  ~ git status      main", "git status"));
        assert!(shows("$ echo 'a  b'", "echo 'a  b' "));
        assert!(!shows("$ secret thing", "git status"));
        assert!(!shows("$ ", ""));
        assert!(!shows("$  ls -la", "ls"));
        assert!(!shows("$ ./tools", "ls"));
    }

    #[test]
    fn prompts_are_left_out_when_guessing() {
        assert_eq!(without_prompt("me@pc:~$ echo '$ x' # y"), "echo '$ x' # y");
        assert_eq!(without_prompt("root@pc:/# ls"), "ls");
        assert_eq!(without_prompt("~/src ❯ make"), "make");
        assert_eq!(without_prompt("make"), "make");
    }

    #[test]
    fn a_status_replaces_a_bare_time() {
        let result = |status| CommandResult {
            status,
            duration: Duration::from_secs(3),
        };
        let mut mark = mark(0, "$ make");
        mark.finish(result(None));
        assert!(!mark.failed());
        mark.finish(result(Some(2)));
        assert!(mark.failed());
        mark.finish(result(Some(0)));
        assert!(mark.failed(), "a later command changed it");
    }

    #[test]
    fn a_command_typed_ahead_changes_the_line_but_not_the_mark() {
        let result = |status| CommandResult {
            status: Some(status),
            duration: Duration::from_secs(3),
        };
        let mut mark = mark(0, "$ make");
        mark.finish(result(0));
        mark.finish(result(2));
        assert!(!mark.failed());
        assert_eq!(mark.closing, Some(result(2)));
    }

    #[test]
    fn marks_on_the_last_screen_are_skipped_going_back() {
        // Marks at 195 and 198 can't scroll past the bottom (190), so from
        // the bottom the previous mark is the first one that can.
        let tops = [100, 195, 198];
        assert_eq!(jump_target(&tops, 190, 190, Direction::Previous), Some(99));
        assert_eq!(jump_target(&[0], 5, 190, Direction::Previous), Some(0));
    }

    #[test]
    fn offset_estimate_matches_vte_after_trim_and_never_goes_negative() {
        // Values seen from VTE: 12000 lines with 10000 lines of scrollback.
        assert_eq!(offset_estimate(12000, 10000.0), 2001);
        assert_eq!(offset_estimate(301, 302.0), 0);
        assert_eq!(offset_estimate(3, 57.0), 0);
    }

    #[test]
    fn reanchor_finds_moved_marks_in_order_and_drops_lost_ones() {
        let marks = [mark(5, "$ ls"), mark(9, "$ gone"), mark(20, "$ ls")];
        let rows: Vec<String> = ["out", "$ ls", "a", "$ ls", "b"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let found = reanchor_rows(&marks, &rows, 100, 80);
        assert_eq!(found, vec![mark(101, "$ ls"), mark(103, "$ ls")]);
    }

    #[test]
    fn explained_text_splits_command_from_output_and_keeps_the_end() {
        let (command, output) = split_command("$ make\nerror: oops\n\n", EXPLAIN_MAX_CHARS);
        assert_eq!(command, "$ make");
        assert_eq!(output, "error: oops");
        assert_eq!(
            split_command("$ true", 10),
            ("$ true".to_string(), String::new())
        );
        let long = format!("$ seq\n{}", "x".repeat(EXPLAIN_MAX_CHARS + 10));
        let (_, output) = split_command(&long, EXPLAIN_MAX_CHARS);
        assert!(output.starts_with("[…earlier output cut…]\n"));
        assert_eq!(
            output.chars().filter(|&c| c == 'x').count(),
            EXPLAIN_MAX_CHARS
        );
    }

    #[test]
    fn continuation_lines_belong_to_the_command_above() {
        let after = |ambiguous| Some(Entered { end: 10, ambiguous });
        assert!(is_continuation(after(false), 11, "for> echo hi"));
        assert!(is_continuation(after(false), 11, ">"));
        assert!(is_continuation(after(false), 11, "cmdsubst quote> x"));
        // Not directly below, a normal prompt, or a shell whose prompt is `> `.
        assert!(!is_continuation(after(false), 12, "> echo hi"));
        assert!(!is_continuation(after(false), 11, "me@host:~$ a > b"));
        assert!(!is_continuation(after(true), 11, "> echo hi"));
        assert!(!is_continuation(None, 11, "> echo hi"));
    }

    #[test]
    fn same_line_allows_rewrapped_prefixes_only_for_full_rows() {
        let full = Mark {
            row: 0,
            text: "$ echo aaaa".to_string(),
            columns: 11,
            prompt_rows: 0,
            typed: None,
            result: None,
            closing: None,
        };
        assert!(same_line("$ echo aaaabbbb", 40, &full));
        assert!(!same_line("$ echo aaaabbbb", 40, &mark(0, "$ echo aaaa")));
        assert!(same_line("$ echo", 6, &mark(0, "$ echo aaaa")));
        assert!(!same_line("", 80, &mark(0, "")));
    }
}
