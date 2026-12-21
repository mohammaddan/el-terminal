//! Find in all tabs (Ctrl+Shift+H): one search over the scrollback of every
//! pane in the window. Picking a result shows its pane, with the scrollback
//! search bar on that match.

use crate::search_bar::Jump;
use gtk4::glib::{self, clone};
use gtk4::prelude::*;
use gtk4::{
    Align, Box as GtkBox, EventControllerKey, Label, ListBox, ListBoxRow, Orientation, PolicyType,
    PropagationPhase, ScrolledWindow, SearchEntry, SelectionMode,
};
use std::cell::RefCell;
use std::rc::Rc;
use vte4::Terminal;

/// Results listed at most; the count above the list says how many there are.
const MAX_RESULTS: usize = 300;
/// Characters of a line shown around its match.
const SNIPPET_CHARS: usize = 90;

/// One pane's text, read after the box opens.
struct Source {
    title: String,
    terminal: glib::WeakRef<Terminal>,
    lines: Vec<String>,
    /// The same lines in lower case, made once so typing only compares.
    lower: Vec<String>,
}

/// A line that contains the query.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Hit {
    source: usize,
    line: usize,
    /// Which match this is in its pane, counting back from the newest (1).
    from_end: usize,
}

type OnJump = Box<dyn Fn(&Terminal, Jump)>;

pub struct FindAll {
    root: GtkBox,
    entry: SearchEntry,
    summary: Label,
    list: ListBox,
    scroll: ScrolledWindow,
    window: gtk4::ApplicationWindow,
    sources: RefCell<Vec<Source>>,
    /// Panes still to be read, in tab order, and what reads them.
    unread: RefCell<std::collections::VecDeque<(String, glib::WeakRef<Terminal>)>>,
    reader: RefCell<Option<glib::SourceId>>,
    hits: RefCell<Vec<Hit>>,
    on_jump: OnJump,
}

impl FindAll {
    /// `on_jump` shows a pane with a match.
    pub fn build(
        window: &gtk4::ApplicationWindow,
        on_jump: impl Fn(&Terminal, Jump) + 'static,
    ) -> Rc<Self> {
        let root = GtkBox::new(Orientation::Vertical, 6);
        root.add_css_class("palette");
        root.add_css_class("find-all");
        root.set_halign(Align::Center);
        root.set_valign(Align::Start);
        root.set_margin_top(48);
        root.set_size_request(640, -1);
        root.set_visible(false);

        let entry = SearchEntry::new();
        entry.set_placeholder_text(Some("Find in all tabs"));
        entry.add_css_class("palette-entry");
        root.append(&entry);

        let summary = Label::new(None);
        summary.add_css_class("palette-shortcut");
        summary.set_xalign(0.0);
        root.append(&summary);

        let list = ListBox::new();
        list.add_css_class("palette-list");
        list.set_selection_mode(SelectionMode::Browse);
        let scroll = ScrolledWindow::new();
        scroll.set_policy(PolicyType::Never, PolicyType::Automatic);
        scroll.set_max_content_height(380);
        scroll.set_propagate_natural_height(true);
        scroll.set_child(Some(&list));
        root.append(&scroll);

        let find = Rc::new(Self {
            root,
            entry,
            summary,
            list,
            scroll,
            window: window.clone(),
            sources: RefCell::new(Vec::new()),
            unread: RefCell::new(Default::default()),
            reader: RefCell::new(None),
            hits: RefCell::new(Vec::new()),
            on_jump: Box::new(on_jump),
        });

        find.entry.connect_search_changed(clone!(
            #[weak]
            find,
            move |_| find.update()
        ));
        find.entry.connect_activate(clone!(
            #[weak]
            find,
            move |_| {
                if let Some(row) = find.list.selected_row() {
                    find.jump(&row);
                }
            }
        ));
        find.list.connect_row_activated(clone!(
            #[weak]
            find,
            move |_, row| find.jump(row)
        ));

        let keys = EventControllerKey::new();
        keys.set_propagation_phase(PropagationPhase::Capture);
        keys.connect_key_pressed(clone!(
            #[weak]
            find,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, _| {
                use gtk4::gdk::Key;
                match key {
                    Key::Escape => find.hide(true),
                    Key::Down | Key::KP_Down => find.move_selection(1),
                    Key::Up | Key::KP_Up => find.move_selection(-1),
                    Key::Page_Down | Key::KP_Page_Down => find.move_selection(10),
                    Key::Page_Up | Key::KP_Page_Up => find.move_selection(-10),
                    _ => return glib::Propagation::Proceed,
                }
                glib::Propagation::Stop
            }
        ));
        find.root.add_controller(keys);

        find.entry.connect_has_focus_notify(clone!(
            #[weak]
            find,
            move |entry| {
                if !entry.has_focus() && find.root.is_visible() {
                    find.hide(false);
                }
            }
        ));
        find
    }

    pub fn widget(&self) -> &GtkBox {
        &self.root
    }

    /// Open over the window, searching `panes` (tab title and terminal), or
    /// close when open. Panes are read one at a time after it opens, so a
    /// window full of long scrollbacks doesn't freeze it.
    pub fn toggle(self: &Rc<Self>, panes: Vec<(String, Terminal)>) {
        if self.root.is_visible() {
            self.hide(true);
            return;
        }
        self.stop_reading();
        self.sources.borrow_mut().clear();
        *self.unread.borrow_mut() = panes
            .into_iter()
            .map(|(title, terminal)| (title, terminal.downgrade()))
            .collect();
        self.root.set_visible(true);
        self.entry.grab_focus();
        self.entry.select_region(0, -1);
        self.update();
        let weak = Rc::downgrade(self);
        let reader = glib::idle_add_local(move || {
            let Some(find) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let next = find.unread.borrow_mut().pop_front();
            if let Some((title, terminal)) = next {
                if let Some(terminal) = terminal.upgrade() {
                    let text = crate::terminal_tab::scrollback_text(&terminal);
                    let lines: Vec<String> = text.lines().map(str::to_string).collect();
                    find.sources.borrow_mut().push(Source {
                        title,
                        lower: lines.iter().map(|line| line.to_lowercase()).collect(),
                        lines,
                        terminal: terminal.downgrade(),
                    });
                }
            }
            let done = find.unread.borrow().is_empty();
            if done {
                // Ending on its own: the id must not be removed again.
                find.reader.borrow_mut().take();
            }
            find.update();
            if done {
                glib::ControlFlow::Break
            } else {
                glib::ControlFlow::Continue
            }
        });
        *self.reader.borrow_mut() = Some(reader);
    }

    fn stop_reading(&self) {
        if let Some(reader) = self.reader.borrow_mut().take() {
            reader.remove();
        }
        self.unread.borrow_mut().clear();
    }

    fn hide(&self, refocus: bool) {
        self.root.set_visible(false);
        self.stop_reading();
        // Don't keep every pane's text around.
        self.sources.borrow_mut().clear();
        self.hits.borrow_mut().clear();
        if refocus {
            let _ = WidgetExt::activate_action(&self.window, "win.focus-active", None);
        }
    }

    fn update(&self) {
        // Keep the highlighted result while more panes come in.
        let selected = self.list.selected_row().map_or(0, |row| row.index());
        while let Some(row) = self.list.row_at_index(0) {
            self.list.remove(&row);
        }
        let query = self.entry.text().to_string();
        let sources = self.sources.borrow();
        let texts: Vec<&[String]> = sources.iter().map(|s| s.lower.as_slice()).collect();
        let hits = find_hits(&texts, &query);
        let panes = {
            let mut panes: Vec<usize> = hits.iter().map(|hit| hit.source).collect();
            panes.dedup();
            panes.len()
        };
        let mut text = summary(query.trim().is_empty(), hits.len(), panes);
        let unread = self.unread.borrow().len();
        if unread > 0 {
            text.push_str(&format!(" · reading {unread} more"));
        }
        self.summary.set_text(&text);
        for (index, hit) in hits.iter().take(MAX_RESULTS).enumerate() {
            let source = &sources[hit.source];
            self.list.append(&result_row(
                index,
                &source.title,
                &snippet(&source.lines[hit.line], &query),
            ));
        }
        *self.hits.borrow_mut() = hits;
        let row = self
            .list
            .row_at_index(selected)
            .or_else(|| self.list.row_at_index(0));
        if let Some(row) = row {
            self.list.select_row(Some(&row));
        }
    }

    fn jump(&self, row: &ListBoxRow) {
        let Ok(index) = row.widget_name().parse::<usize>() else {
            return;
        };
        let Some(hit) = self.hits.borrow().get(index).cloned() else {
            return;
        };
        let (terminal, jump) = {
            let sources = self.sources.borrow();
            let source = &sources[hit.source];
            let line = source.lines[hit.line].clone();
            let same = |other: &String| other.trim_end() == line.trim_end();
            let jump = Jump {
                query: self.entry.text().trim().to_string(),
                line_from_end: source.lines[hit.line..].iter().filter(|l| same(l)).count(),
                line,
                match_from_end: hit.from_end,
            };
            (source.terminal.upgrade(), jump)
        };
        self.hide(false);
        if let Some(terminal) = terminal {
            (self.on_jump)(&terminal, jump);
        }
    }

    fn move_selection(&self, step: i32) {
        let count = self.hits.borrow().len().min(MAX_RESULTS) as i32;
        if count == 0 {
            return;
        }
        let current = self.list.selected_row().map_or(0, |row| row.index());
        let next = (current + step).clamp(0, count - 1);
        if let Some(row) = self.list.row_at_index(next) {
            self.list.select_row(Some(&row));
            if let Some(bounds) = row.compute_bounds(&self.list) {
                let adjustment = self.scroll.vadjustment();
                let (top, bottom) = (bounds.y() as f64, (bounds.y() + bounds.height()) as f64);
                if top < adjustment.value() {
                    adjustment.set_value(top);
                } else if bottom > adjustment.value() + adjustment.page_size() {
                    adjustment.set_value(bottom - adjustment.page_size());
                }
            }
        }
    }
}

fn result_row(index: usize, title: &str, text: &str) -> ListBoxRow {
    let row = ListBoxRow::new();
    row.set_widget_name(&index.to_string());
    let content = GtkBox::new(Orientation::Horizontal, 12);
    content.add_css_class("palette-row");
    let tab = Label::new(Some(title));
    tab.add_css_class("palette-shortcut");
    tab.set_xalign(0.0);
    tab.set_width_chars(14);
    tab.set_max_width_chars(14);
    tab.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    content.append(&tab);
    let line = Label::new(Some(text));
    line.add_css_class("find-all-line");
    line.set_xalign(0.0);
    line.set_hexpand(true);
    line.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    content.append(&line);
    row.set_child(Some(&content));
    row
}

fn summary(empty_query: bool, hits: usize, panes: usize) -> String {
    match (empty_query, hits) {
        (true, _) => "Type to search every pane's scrollback".into(),
        (false, 0) => "No matches".into(),
        (false, n) => {
            let lines = if n == 1 {
                "1 line".to_string()
            } else {
                format!("{n} lines")
            };
            let panes = if panes == 1 {
                "1 pane".to_string()
            } else {
                format!("{panes} panes")
            };
            let shown = if n > MAX_RESULTS {
                format!(", first {MAX_RESULTS} shown")
            } else {
                String::new()
            };
            format!("{lines} in {panes}{shown}")
        }
    }
}

/// Lines that contain `query` (ignoring case; `panes` are already in lower
/// case), newest pane line last within each pane, with the position of each
/// line's last match counted from the end of its pane, as the scrollback
/// search steps back to it.
fn find_hits(panes: &[&[String]], query: &str) -> Vec<Hit> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return Vec::new();
    }
    let mut hits = Vec::new();
    for (source, lines) in panes.iter().enumerate() {
        let counts: Vec<usize> = lines
            .iter()
            .map(|line| line.matches(&query).count())
            .collect();
        let mut after = 0;
        let mut found = Vec::new();
        for (line, count) in counts.iter().enumerate().rev() {
            if *count > 0 {
                // The scrollback search lands on a line's first match when
                // going back, so count to it.
                found.push(Hit {
                    source,
                    line,
                    from_end: after + count,
                });
            }
            after += count;
        }
        found.reverse();
        hits.extend(found);
    }
    hits
}

/// Part of `line` around the first match, trimmed to fit.
fn snippet(line: &str, query: &str) -> String {
    let line = line.trim();
    let chars: Vec<char> = line.chars().collect();
    if chars.len() <= SNIPPET_CHARS {
        return line.to_string();
    }
    let lower = line.to_lowercase();
    let at = lower
        .find(&query.trim().to_lowercase())
        .map_or(0, |byte| lower[..byte].chars().count());
    let start = at
        .saturating_sub(SNIPPET_CHARS / 3)
        .min(chars.len() - SNIPPET_CHARS);
    let mut out: String = chars[start..start + SNIPPET_CHARS].iter().collect();
    if start > 0 {
        out.insert(0, '…');
    }
    if start + SNIPPET_CHARS < chars.len() {
        out.push('…');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &str) -> Vec<String> {
        text.lines().map(str::to_lowercase).collect()
    }

    #[test]
    fn hits_count_back_from_the_newest_match_in_each_pane() {
        let a = lines("error one\nok\nERROR two error three\nfine");
        let b = lines("nothing\nerror here");
        let hits = find_hits(&[&a, &b], " Error ");
        assert_eq!(
            hits,
            vec![
                Hit {
                    source: 0,
                    line: 0,
                    from_end: 3
                },
                Hit {
                    source: 0,
                    line: 2,
                    from_end: 2
                },
                Hit {
                    source: 1,
                    line: 1,
                    from_end: 1
                },
            ]
        );
        assert!(find_hits(&[&a], "  ").is_empty());
    }

    #[test]
    fn long_lines_are_cut_around_the_match() {
        let long = format!("{}needle{}", "a".repeat(200), "b".repeat(200));
        let shown = snippet(&long, "NEEDLE");
        assert!(shown.contains("needle"));
        assert!(shown.starts_with('…') && shown.ends_with('…'));
        assert_eq!(snippet("  short line ", "x"), "short line");
    }

    #[test]
    fn the_summary_says_what_was_found() {
        assert_eq!(summary(false, 0, 0), "No matches");
        assert_eq!(summary(false, 1, 1), "1 line in 1 pane");
        assert_eq!(
            summary(false, 500, 3),
            "500 lines in 3 panes, first 300 shown"
        );
    }
}
