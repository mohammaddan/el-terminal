//! Jumping between the command lines in a pane's scrollback.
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
//!   so a running maximum of it follows the offset.
//! - Changing the width re-wraps long lines, which renumbers rows. Each mark
//!   keeps its line's text and is found again by that text when it no longer
//!   matches its row.

use crate::terminal_tab;
use gtk4::gdk::{Key, ModifierType};
use gtk4::glib;
use gtk4::prelude::*;
use gtk4::EventControllerKey;
use std::cell::RefCell;
use std::collections::HashMap;
use vte4::prelude::*;
use vte4::{Format, Terminal};

/// Oldest marks are dropped beyond this many per pane.
const MAX_MARKS: usize = 2000;
/// Rows of context kept above a command line when jumping to it, so the first
/// line of a two-line prompt stays in view.
const CONTEXT_ROWS: i64 = 1;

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
}

#[derive(Default)]
struct PaneMarks {
    /// Ordered by row, oldest first.
    marks: Vec<Mark>,
    /// Best known absolute row of scroll position 0.
    offset: i64,
    /// Width the offset was measured at; a change re-wraps and renumbers.
    columns: i64,
}

thread_local! {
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
    terminal.connect_contents_changed(|terminal| {
        if terminal_tab::shell_has_foreground(terminal) {
            with_marks(terminal, |pane| sample_offset(terminal, pane));
        }
    });

    let enter = EventControllerKey::new();
    enter.set_propagation_phase(gtk4::PropagationPhase::Capture);
    let weak = terminal.downgrade();
    enter.connect_key_pressed(move |_, key, _code, mods| {
        let plain = !mods.intersects(ModifierType::CONTROL_MASK | ModifierType::ALT_MASK);
        if plain && (key == Key::Return || key == Key::KP_Enter) {
            if let Some(terminal) = weak.upgrade() {
                record(&terminal);
            }
        }
        glib::Propagation::Proceed
    });
    terminal.add_controller(enter);

    terminal.connect_destroy(|terminal| {
        MARKS.with(|map| map.borrow_mut().remove(&key(terminal)));
    });
}

/// Scroll to the previous or next command line. False when there is none.
pub fn jump(terminal: &Terminal, direction: Direction) -> bool {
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
            .map(|mark| mark.row - pane.offset)
            .collect::<Vec<_>>()
    });
    let max_top = (adjustment.upper() - adjustment.page_size()).max(0.0).round() as i64;
    let current = adjustment.value().round() as i64;
    match jump_target(&tops, current, max_top, direction) {
        Some(top) => {
            adjustment.set_value(top as f64);
            true
        }
        None => false,
    }
}

fn record(terminal: &Terminal) {
    if !terminal_tab::shell_has_foreground(terminal) {
        return;
    }
    let (_, row) = terminal.cursor_position();
    let text = row_text(terminal, row);
    if text.trim().is_empty() {
        return;
    }
    let columns = terminal.column_count();
    with_marks(terminal, |pane| {
        sample_offset(terminal, pane);
        // Marks from before a re-wrap are renumbered when next needed; never
        // keep one at or below the new row, which only grows.
        pane.marks.retain(|mark| mark.row < row);
        pane.marks.push(Mark { row, text, columns });
        if pane.marks.len() > MAX_MARKS {
            let extra = pane.marks.len() - MAX_MARKS;
            pane.marks.drain(..extra);
        }
    });
}

/// Update the scroll offset estimate. Call only while the shell owns the
/// terminal: a full-screen program's screen says nothing about scrollback.
fn sample_offset(terminal: &Terminal, pane: &mut PaneMarks) {
    let Some(adjustment) = terminal.vadjustment() else {
        return;
    };
    let (_, cursor_row) = terminal.cursor_position();
    let estimate = offset_estimate(cursor_row, adjustment.upper());
    let columns = terminal.column_count();
    if columns != pane.columns {
        // Re-wrapping renumbers rows, so the old maximum no longer holds.
        pane.columns = columns;
        pane.offset = estimate;
    } else {
        pane.offset = pane.offset.max(estimate);
    }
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
    let rows: Vec<String> = (top..=cursor_row).map(|row| row_text(terminal, row)).collect();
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
    text.map(|text| text.trim_end().to_string()).unwrap_or_default()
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
    fn same_line_allows_rewrapped_prefixes_only_for_full_rows() {
        let full = Mark {
            row: 0,
            text: "$ echo aaaa".to_string(),
            columns: 11,
        };
        assert!(same_line("$ echo aaaabbbb", 40, &full));
        assert!(!same_line("$ echo aaaabbbb", 40, &mark(0, "$ echo aaaa")));
        assert!(same_line("$ echo", 6, &mark(0, "$ echo aaaa")));
        assert!(!same_line("", 80, &mark(0, "")));
    }
}
