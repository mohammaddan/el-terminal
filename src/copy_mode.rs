//! Copy mode (Ctrl+Shift+X): move a cursor through the scrollback with the
//! keyboard, select with `v` (or whole lines with `V`), and copy with `y` or
//! Enter. Vim keys and the arrow keys both work; Escape or `q` leaves.

use crate::terminal_tab;
use gtk4::gdk::{Key, ModifierType};
use gtk4::glib;
use gtk4::prelude::*;
use gtk4::{DrawingArea, EventControllerKey, Label, Overlay, PropagationPhase};
use std::cell::RefCell;
use std::rc::Rc;
use vte4::prelude::*;
use vte4::{Format, Terminal};

/// A position in the scrollback: absolute row and cell column.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Pos {
    row: i64,
    col: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Select {
    None,
    Chars(Pos),
    Lines(Pos),
}

struct Active {
    terminal: glib::WeakRef<Terminal>,
    overlay: Overlay,
    area: DrawingArea,
    badge: Label,
    keys: EventControllerKey,
    handlers: Vec<(glib::Object, glib::SignalHandlerId)>,
    /// Absolute row at scroll position 0.
    offset: i64,
    cursor: Pos,
    select: Select,
    /// `g` was pressed; a second one goes to the top.
    pending_g: bool,
}

thread_local! {
    static ACTIVE: RefCell<Option<Rc<RefCell<Active>>>> = const { RefCell::new(None) };
}

/// Start copy mode in `terminal`, or leave it if it is on there.
pub fn toggle(terminal: &Terminal) {
    let here = active().is_some_and(|a| a.borrow().terminal.upgrade().as_ref() == Some(terminal));
    stop();
    if !here {
        start(terminal);
    }
}

fn active() -> Option<Rc<RefCell<Active>>> {
    ACTIVE.with(|a| a.borrow().clone())
}

fn start(terminal: &Terminal) {
    let Some(overlay) = terminal.parent().and_downcast::<Overlay>() else {
        return;
    };
    let Some(adjustment) = terminal.vadjustment() else {
        return;
    };
    let offset = crate::prompt_marks::row_offset(terminal);
    let top = offset + adjustment.value().floor() as i64;
    let rows = terminal.row_count();
    let (cursor_col, cursor_row) = terminal.cursor_position();
    let cursor = if (top..top + rows).contains(&cursor_row) {
        Pos {
            row: cursor_row,
            col: cursor_col,
        }
    } else {
        Pos {
            row: top + rows - 1,
            col: 0,
        }
    };

    let area = DrawingArea::new();
    area.add_css_class("copy-mode");
    area.set_can_target(false);
    overlay.add_overlay(&area);
    let badge = Label::new(None);
    badge.add_css_class("copy-mode-badge");
    badge.set_halign(gtk4::Align::End);
    badge.set_valign(gtk4::Align::End);
    badge.set_margin_end(14);
    badge.set_margin_bottom(6);
    badge.set_can_target(false);
    overlay.add_overlay(&badge);

    let keys = EventControllerKey::new();
    keys.set_propagation_phase(PropagationPhase::Capture);
    keys.connect_key_pressed(|_, key, _, mods| {
        on_key(key, mods);
        glib::Propagation::Stop
    });
    terminal.add_controller(keys.clone());

    let redraw = {
        let area = area.downgrade();
        move || {
            if let Some(area) = area.upgrade() {
                area.queue_draw();
            }
        }
    };
    let redraw_too = redraw.clone();
    let handlers = vec![
        (
            adjustment.clone().upcast::<glib::Object>(),
            adjustment.connect_value_changed(move |_| redraw()),
        ),
        (
            terminal.clone().upcast(),
            terminal.connect_contents_changed(move |_| redraw_too()),
        ),
        // Another tab, or the pane closing.
        (
            terminal.clone().upcast(),
            terminal.connect_unmap(|_| stop()),
        ),
    ];

    let state = Rc::new(RefCell::new(Active {
        terminal: terminal.downgrade(),
        overlay,
        area: area.clone(),
        badge,
        keys,
        handlers,
        offset,
        cursor,
        select: Select::None,
        pending_g: false,
    }));
    let weak = Rc::downgrade(&state);
    area.set_draw_func(move |area, cr, _, _| {
        if let Some(state) = weak.upgrade() {
            draw(&state.borrow(), area, cr);
        }
    });
    ACTIVE.with(|a| *a.borrow_mut() = Some(state.clone()));
    show_badge(&state.borrow());
    terminal.grab_focus();
}

/// Leave copy mode wherever it is on.
pub fn stop() {
    let Some(state) = ACTIVE.with(|a| a.borrow_mut().take()) else {
        return;
    };
    let mut state = state.borrow_mut();
    state.overlay.remove_overlay(&state.area);
    state.overlay.remove_overlay(&state.badge);
    for (object, handler) in state.handlers.drain(..) {
        object.disconnect(handler);
    }
    if let Some(terminal) = state.terminal.upgrade() {
        terminal.remove_controller(&state.keys);
    }
}

fn on_key(key: Key, mods: ModifierType) {
    let Some(state) = active() else {
        return;
    };
    let Some(terminal) = state.borrow().terminal.upgrade() else {
        stop();
        return;
    };
    if is_modifier(key) {
        return;
    }
    let ctrl = mods.contains(ModifierType::CONTROL_MASK);
    let rows = terminal.row_count();
    let mut s = state.borrow_mut();
    let pending_g = std::mem::take(&mut s.pending_g);
    let cursor = s.cursor;
    let text = |row: i64| row_text(&terminal, row);
    let (first_row, last_row) = row_range(&terminal, s.offset);
    let top = view_top(&terminal, s.offset);
    let mut to = cursor;
    match key {
        Key::Escape if s.select != Select::None => s.select = Select::None,
        Key::Escape | Key::q => {
            drop(s);
            stop();
            return;
        }
        Key::y | Key::Return | Key::KP_Enter => {
            let copied = selected_text(&terminal, cursor, s.select);
            drop(s);
            stop();
            if let Some(text) = copied.filter(|t| !t.is_empty()) {
                terminal_tab::copy_to_clipboard(&terminal, &text);
            }
            return;
        }
        Key::v if !ctrl => {
            s.select = match s.select {
                Select::Chars(_) => Select::None,
                _ => Select::Chars(cursor),
            }
        }
        Key::V => {
            s.select = match s.select {
                Select::Lines(_) => Select::None,
                _ => Select::Lines(cursor),
            }
        }
        Key::h | Key::Left => to.col -= 1,
        Key::l | Key::Right => to.col += 1,
        Key::j | Key::Down => to.row += 1,
        Key::k | Key::Up => to.row -= 1,
        Key::_0 | Key::Home => to.col = 0,
        Key::asciicircum => to.col = first_text_col(&text(cursor.row)),
        Key::dollar | Key::End => to.col = last_text_col(&text(cursor.row)),
        Key::w => to = next_word(&text, cursor, last_row, WordEdge::Start),
        Key::e => to = next_word(&text, cursor, last_row, WordEdge::End),
        Key::b if !ctrl => to = previous_word(&text, cursor, first_row),
        Key::g if pending_g => {
            to = Pos {
                row: first_row,
                col: 0,
            }
        }
        Key::g => s.pending_g = true,
        Key::G => {
            let (_, row) = terminal.cursor_position();
            to = Pos { row, col: 0 };
        }
        Key::H => to.row = top,
        Key::M => to.row = top + rows / 2,
        Key::L => to.row = top + rows - 1,
        Key::u if ctrl => to.row -= rows / 2,
        Key::d if ctrl => to.row += rows / 2,
        Key::b if ctrl => to.row -= rows,
        Key::f if ctrl => to.row += rows,
        Key::Page_Up | Key::KP_Page_Up => to.row -= rows,
        Key::Page_Down | Key::KP_Page_Down => to.row += rows,
        _ => {}
    }
    to.row = to.row.clamp(first_row, last_row.max(first_row));
    to.col = to.col.clamp(0, (terminal.column_count() - 1).max(0));
    s.cursor = to;
    let offset = s.offset;
    show_badge(&s);
    s.area.queue_draw();
    drop(s);
    scroll_to(&terminal, offset, to.row);
}

fn is_modifier(key: Key) -> bool {
    matches!(
        key,
        Key::Shift_L
            | Key::Shift_R
            | Key::Control_L
            | Key::Control_R
            | Key::Alt_L
            | Key::Alt_R
            | Key::Super_L
            | Key::Super_R
            | Key::Caps_Lock
            | Key::ISO_Level3_Shift
    )
}

fn show_badge(state: &Active) {
    let text = match state.select {
        Select::None => "COPY  v select · V lines · y copy · Esc",
        Select::Chars(_) => "COPY · SELECT  y copy · Esc",
        Select::Lines(_) => "COPY · LINES  y copy · Esc",
    };
    state.badge.set_text(text);
}

/// First and last rows the terminal holds.
fn row_range(terminal: &Terminal, offset: i64) -> (i64, i64) {
    let upper = terminal.vadjustment().map_or(0.0, |a| a.upper());
    (offset, offset + upper.round() as i64 - 1)
}

fn view_top(terminal: &Terminal, offset: i64) -> i64 {
    offset + terminal.vadjustment().map_or(0.0, |a| a.value()).floor() as i64
}

/// Scroll so `row` is in view.
fn scroll_to(terminal: &Terminal, offset: i64, row: i64) {
    let Some(adjustment) = terminal.vadjustment() else {
        return;
    };
    let rows = terminal.row_count();
    let top = view_top(terminal, offset);
    let value = if row < top {
        row - offset
    } else if row >= top + rows {
        row - offset - rows + 1
    } else {
        return;
    };
    let max = (adjustment.upper() - adjustment.page_size()).max(0.0);
    adjustment.set_value((value as f64).clamp(0.0, max));
}

fn row_text(terminal: &Terminal, row: i64) -> String {
    let (text, _) = terminal.text_range_format(Format::Text, row, 0, row, terminal.column_count());
    text.map(|t| t.trim_end_matches('\n').to_string())
        .unwrap_or_default()
}

/// Each character of a row with the cell column it starts at.
fn cells(text: &str) -> Vec<(i64, char)> {
    let mut col = 0;
    text.chars()
        .map(|ch| {
            let at = col;
            col += terminal_tab::cell_width(ch) as i64;
            (at, ch)
        })
        .collect()
}

fn first_text_col(text: &str) -> i64 {
    cells(text)
        .into_iter()
        .find(|(_, ch)| !ch.is_whitespace())
        .map_or(0, |(col, _)| col)
}

fn last_text_col(text: &str) -> i64 {
    cells(text)
        .into_iter()
        .rev()
        .find(|(_, ch)| !ch.is_whitespace())
        .map_or(0, |(col, _)| col)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    Space,
    Word,
    Punct,
}

fn class(ch: char) -> Class {
    if ch.is_whitespace() {
        Class::Space
    } else if ch.is_alphanumeric() || ch == '_' {
        Class::Word
    } else {
        Class::Punct
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WordEdge {
    Start,
    End,
}

/// The next word start (`w`) or word end (`e`) after `from`, on later rows
/// if this one has none.
fn next_word(text: &impl Fn(i64) -> String, from: Pos, last_row: i64, edge: WordEdge) -> Pos {
    let mut row = from.row;
    let mut after = from.col;
    while row <= last_row {
        let line = cells(&text(row));
        for (i, &(col, ch)) in line.iter().enumerate() {
            if col <= after || class(ch) == Class::Space {
                continue;
            }
            let prev = i.checked_sub(1).map(|p| class(line[p].1));
            let next = line.get(i + 1).map(|n| class(n.1));
            let hit = match edge {
                WordEdge::Start => prev != Some(class(ch)),
                WordEdge::End => next != Some(class(ch)),
            };
            if hit {
                return Pos { row, col };
            }
        }
        row += 1;
        after = -1;
    }
    from
}

/// The start of the word before `from`, on earlier rows if needed.
fn previous_word(text: &impl Fn(i64) -> String, from: Pos, first_row: i64) -> Pos {
    let mut row = from.row;
    let mut before = from.col;
    while row >= first_row {
        let line = cells(&text(row));
        for (i, &(col, ch)) in line.iter().enumerate().rev() {
            if col >= before || class(ch) == Class::Space {
                continue;
            }
            let prev = i.checked_sub(1).map(|p| class(line[p].1));
            if prev != Some(class(ch)) {
                return Pos { row, col };
            }
        }
        row -= 1;
        before = i64::MAX;
    }
    from
}

/// The text from the selection's start to the cursor, or the cursor's line
/// when nothing is selected.
fn selected_text(terminal: &Terminal, cursor: Pos, select: Select) -> Option<String> {
    let columns = terminal.column_count();
    let (start, end, lines) = match select {
        Select::None => (cursor, cursor, true),
        Select::Chars(anchor) => (anchor.min(cursor), anchor.max(cursor), false),
        Select::Lines(anchor) => (anchor.min(cursor), anchor.max(cursor), true),
    };
    let (text, _) = if lines {
        terminal.text_range_format(Format::Text, start.row, 0, end.row, columns)
    } else {
        // The end column is exclusive; include a wide character whole.
        let width = cells(&row_text(terminal, end.row))
            .into_iter()
            .find(|(col, _)| *col == end.col)
            .map_or(1, |(_, ch)| terminal_tab::cell_width(ch).max(1) as i64);
        terminal.text_range_format(Format::Text, start.row, start.col, end.row, end.col + width)
    };
    let text = text?.to_string();
    Some(if lines {
        text.trim_end_matches('\n').to_string()
    } else {
        text
    })
}

/// Rows of the selection with the cell columns covered on each.
fn selection_spans(cursor: Pos, select: Select, columns: i64) -> Vec<(i64, i64, i64)> {
    let (start, end, lines) = match select {
        Select::None => return Vec::new(),
        Select::Chars(anchor) => (anchor.min(cursor), anchor.max(cursor), false),
        Select::Lines(anchor) => (anchor.min(cursor), anchor.max(cursor), true),
    };
    (start.row..=end.row)
        .map(|row| {
            let from = if lines || row > start.row {
                0
            } else {
                start.col
            };
            let to = if lines || row < end.row {
                columns
            } else {
                end.col + 1
            };
            (row, from, to)
        })
        .collect()
}

fn draw(state: &Active, area: &DrawingArea, cr: &gtk4::cairo::Context) {
    let Some(terminal) = state.terminal.upgrade() else {
        return;
    };
    let Some(origin) = terminal.compute_point(area, &gtk4::graphene::Point::new(0.0, 0.0)) else {
        return;
    };
    let (x0, y0) = (f64::from(origin.x()), f64::from(origin.y()));
    let cell_w = terminal.char_width() as f64;
    let cell_h = terminal.char_height() as f64;
    let top = view_top(&terminal, state.offset);
    let rows = terminal.row_count();
    let color = area.color();
    let (r, g, b) = (
        color.red().into(),
        color.green().into(),
        color.blue().into(),
    );

    cr.set_source_rgba(r, g, b, 0.28);
    for (row, from, to) in selection_spans(state.cursor, state.select, terminal.column_count()) {
        if (top..top + rows).contains(&row) {
            let y = y0 + (row - top) as f64 * cell_h;
            cr.rectangle(
                x0 + from as f64 * cell_w,
                y,
                (to - from) as f64 * cell_w,
                cell_h,
            );
        }
    }
    let _ = cr.fill();

    if (top..top + rows).contains(&state.cursor.row) {
        let x = x0 + state.cursor.col as f64 * cell_w;
        let y = y0 + (state.cursor.row - top) as f64 * cell_h;
        cr.set_source_rgba(r, g, b, 0.45);
        cr.rectangle(x, y, cell_w, cell_h);
        let _ = cr.fill_preserve();
        cr.set_source_rgba(r, g, b, 1.0);
        cr.set_line_width(1.0);
        let _ = cr.stroke();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(lines: &'static [&'static str]) -> impl Fn(i64) -> String {
        move |row| lines.get(row as usize).copied().unwrap_or("").to_string()
    }

    #[test]
    fn w_and_e_move_by_words_across_rows() {
        let text = screen(&["ls -la /tmp", "", "  done"]);
        let at = |row, col| Pos { row, col };
        let w = |p| next_word(&text, p, 2, WordEdge::Start);
        let e = |p| next_word(&text, p, 2, WordEdge::End);
        assert_eq!(w(at(0, 0)), at(0, 3));
        assert_eq!(w(at(0, 3)), at(0, 4));
        assert_eq!(w(at(0, 4)), at(0, 7));
        assert_eq!(w(at(0, 7)), at(0, 8));
        assert_eq!(w(at(0, 8)), at(2, 2));
        assert_eq!(e(at(0, 0)), at(0, 1));
        assert_eq!(e(at(0, 8)), at(0, 10));
        // Nothing after the last word: stay.
        assert_eq!(w(at(2, 2)), at(2, 2));
    }

    #[test]
    fn b_goes_back_to_word_starts() {
        let text = screen(&["one two", "three"]);
        let at = |row, col| Pos { row, col };
        let b = |p| previous_word(&text, p, 0);
        assert_eq!(b(at(1, 3)), at(1, 0));
        assert_eq!(b(at(1, 0)), at(0, 4));
        assert_eq!(b(at(0, 4)), at(0, 0));
        assert_eq!(b(at(0, 0)), at(0, 0));
    }

    #[test]
    fn line_ends_skip_blanks() {
        assert_eq!(first_text_col("   x y  "), 3);
        assert_eq!(last_text_col("   x y  "), 5);
        assert_eq!(last_text_col(""), 0);
        assert_eq!(cells("ab"), vec![(0, 'a'), (1, 'b')]);
    }

    #[test]
    fn selections_cover_rows_between_anchor_and_cursor() {
        let at = |row, col| Pos { row, col };
        assert_eq!(selection_spans(at(5, 2), Select::None, 80), vec![]);
        assert_eq!(
            selection_spans(at(5, 2), Select::Chars(at(3, 4)), 80),
            vec![(3, 4, 80), (4, 0, 80), (5, 0, 3)]
        );
        assert_eq!(
            selection_spans(at(3, 9), Select::Chars(at(3, 4)), 80),
            vec![(3, 4, 10)]
        );
        assert_eq!(
            selection_spans(at(3, 9), Select::Lines(at(4, 0)), 80),
            vec![(3, 0, 80), (4, 0, 80)]
        );
    }
}
