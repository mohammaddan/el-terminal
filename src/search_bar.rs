//! Scrollback search: a floating bar over the terminal (Ctrl+Shift+F).
//!
//! Uses VTE's own regex search, which scrolls to and selects each match.
//! The bar floats over the terminal instead of taking a row, so opening it
//! never resizes the terminal (and never makes a TUI redraw).

use gtk4::glib;
use gtk4::prelude::*;
use gtk4::{
    Align, Box as GtkBox, Button, EventControllerKey, Label, Orientation, PropagationPhase,
    SearchEntry, ToggleButton,
};
use std::cell::RefCell;
use std::rc::Rc;
use vte4::prelude::*;
use vte4::{Format, Regex, Terminal};

/// PCRE2 compile flags. VTE search regexes must be multiline.
const PCRE2_CASELESS: u32 = 0x0000_0008;
const PCRE2_MULTILINE: u32 = 0x0000_0400;

/// Longest selection used to prefill the query when the bar opens.
const PREFILL_MAX_CHARS: usize = 200;

pub struct SearchBar {
    root: GtkBox,
    entry: SearchEntry,
    status: Label,
    case_btn: ToggleButton,
    regex_btn: ToggleButton,
    get_terminal: Box<dyn Fn() -> Option<Terminal>>,
    /// Terminal the current regex was set on, so it can be cleared when the
    /// user switches pane/tab or closes the bar. Weak: panes can close anytime.
    searched: RefCell<Option<glib::WeakRef<Terminal>>>,
    /// The query last searched for, so a `search-changed` that changes
    /// nothing (the entry can send two for one edit) doesn't start over.
    searched_query: RefCell<String>,
}

/// A match Find in All Tabs wants shown.
pub struct Jump {
    pub query: String,
    /// The whole line it is in, and how many lines the same as it there are
    /// from it to the end (1 when it is the newest).
    pub line: String,
    pub line_from_end: usize,
    /// Which match of the query it is, counting back from the newest.
    pub match_from_end: usize,
}

/// One search in the walk to a match.
#[derive(Clone)]
enum Seek {
    /// Search for the line itself.
    Line(Regex),
    /// Switch back to the query.
    Query,
    Older,
    Newer,
}

#[derive(Clone, Copy)]
enum Direction {
    /// Towards older output (up).
    Older,
    /// Towards newer output (down).
    Newer,
}

impl SearchBar {
    pub fn build(get_terminal: impl Fn() -> Option<Terminal> + 'static) -> Rc<Self> {
        let root = GtkBox::new(Orientation::Horizontal, 4);
        root.add_css_class("search-bar");
        root.set_halign(Align::End);
        root.set_valign(Align::Start);
        root.set_visible(false);

        let entry = SearchEntry::new();
        entry.add_css_class("search-entry");
        entry.set_placeholder_text(Some("Search scrollback"));
        entry.set_width_chars(22);

        let status = Label::new(None);
        status.add_css_class("search-status");
        status.set_visible(false);

        let case_btn = ToggleButton::with_label("Aa");
        case_btn.add_css_class("search-toggle");
        case_btn.set_tooltip_text(Some("Match case"));
        case_btn.set_focus_on_click(false);

        let regex_btn = ToggleButton::with_label(".*");
        regex_btn.add_css_class("search-toggle");
        regex_btn.set_tooltip_text(Some("Regular expression"));
        regex_btn.set_focus_on_click(false);

        let older_btn = Button::from_icon_name("go-up-symbolic");
        older_btn.add_css_class("search-nav");
        older_btn.set_tooltip_text(Some("Previous match (Enter)"));
        older_btn.set_focus_on_click(false);

        let newer_btn = Button::from_icon_name("go-down-symbolic");
        newer_btn.add_css_class("search-nav");
        newer_btn.set_tooltip_text(Some("Next match (Shift+Enter)"));
        newer_btn.set_focus_on_click(false);

        let close_btn = Button::from_icon_name("window-close-symbolic");
        close_btn.add_css_class("search-nav");
        close_btn.set_tooltip_text(Some("Close (Esc)"));
        close_btn.set_focus_on_click(false);

        root.append(&entry);
        root.append(&status);
        root.append(&case_btn);
        root.append(&regex_btn);
        root.append(&older_btn);
        root.append(&newer_btn);
        root.append(&close_btn);

        let bar = Rc::new(Self {
            root,
            entry,
            status,
            case_btn,
            regex_btn,
            get_terminal: Box::new(get_terminal),
            searched: RefCell::new(None),
            searched_query: RefCell::new(String::new()),
        });
        bar.wire(&older_btn, &newer_btn, &close_btn);
        bar
    }

    pub fn widget(&self) -> &GtkBox {
        &self.root
    }

    /// Show the bar and focus the query. A short single-line selection in the
    /// terminal becomes the query, like most editors do.
    pub fn open(&self) {
        if let Some(prefill) = (self.get_terminal)().and_then(|t| selection_prefill(&t)) {
            self.entry.set_text(&prefill);
        }
        self.root.set_visible(true);
        self.entry.grab_focus();
        self.entry.select_region(0, -1);
        self.restart();
    }

    /// Show the bar searching for `jump.query` (plain text, any case), on
    /// its first match in the line Find in All Tabs picked.
    pub fn show_match(self: &Rc<Self>, jump: Jump) {
        self.case_btn.set_active(false);
        self.regex_btn.set_active(false);
        self.root.set_visible(true);
        self.entry.set_text(&jump.query);
        self.entry.grab_focus();
        self.entry.set_position(-1);
        let Some(terminal) = self.prepare() else {
            return;
        };
        let line = format!("^{}\\s*$", escape_pattern(jump.line.trim_end()));
        let mut actions: Vec<Seek> = match Regex::for_search(&line, PCRE2_MULTILINE) {
            Ok(regex) => std::iter::once(Seek::Line(regex))
                .chain(std::iter::repeat_n(
                    Seek::Older,
                    jump.line_from_end.saturating_sub(1),
                ))
                // The query's last match before the line, then the next
                // one: the line's first.
                .chain([Seek::Query, Seek::Older, Seek::Newer])
                .collect(),
            Err(_) => Vec::new(),
        };
        let nth = jump.match_from_end;
        let counting = move || {
            std::iter::once(Seek::Query)
                .chain(std::iter::repeat_n(Seek::Older, nth))
                .collect::<Vec<_>>()
        };
        if actions.is_empty() {
            actions = counting();
        }
        actions.reverse();
        let actions = RefCell::new(actions);
        terminal.unselect_all();
        // VTE moves on from a match only once it has drawn the selection
        // the last search made, so each search waits for the next frame.
        let weak = Rc::downgrade(self);
        let query = jump.query.clone();
        let first = std::cell::Cell::new(true);
        terminal.add_tick_callback(move |terminal, _| {
            let Some(bar) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            // Typed over or closed meanwhile: leave the search alone.
            if !bar.root.is_visible() || bar.entry.text() != query.as_str() {
                return glib::ControlFlow::Break;
            }
            let Some(terminal) = terminal.downcast_ref::<Terminal>() else {
                return glib::ControlFlow::Break;
            };
            let Some(action) = actions.borrow_mut().pop() else {
                return glib::ControlFlow::Break;
            };
            let found = match action {
                Seek::Line(regex) => {
                    terminal.search_set_regex(Some(&regex), 0);
                    terminal.search_find_previous()
                }
                Seek::Query => {
                    bar.prepare();
                    true
                }
                Seek::Older => terminal.search_find_previous(),
                Seek::Newer => terminal.search_find_next(),
            };
            // The line isn't in the text as VTE searches it: count instead.
            if first.replace(false) && !found {
                let mut counted = counting();
                counted.reverse();
                *actions.borrow_mut() = counted;
                terminal.unselect_all();
            }
            if actions.borrow().is_empty() {
                bar.set_status(None);
                return glib::ControlFlow::Break;
            }
            glib::ControlFlow::Continue
        });
    }

    /// Hide the bar, drop the highlight regex and give focus back to the shell.
    pub fn close(&self) {
        self.root.set_visible(false);
        self.clear_searched();
        self.set_status(None);
        if let Some(terminal) = (self.get_terminal)() {
            terminal.grab_focus();
        }
    }

    fn wire(self: &Rc<Self>, older_btn: &Button, newer_btn: &Button, close_btn: &Button) {
        let weak = Rc::downgrade(self);
        self.entry.connect_search_changed(move |entry| {
            if let Some(bar) = weak.upgrade() {
                if *bar.searched_query.borrow() != entry.text().as_str() {
                    bar.restart();
                }
            }
        });

        // Enter = older (up the scrollback, where you usually want to go).
        let weak = Rc::downgrade(self);
        self.entry.connect_activate(move |_| {
            if let Some(bar) = weak.upgrade() {
                bar.step(Direction::Older);
            }
        });
        // Ctrl+G / Ctrl+Shift+G, built into SearchEntry.
        let weak = Rc::downgrade(self);
        self.entry.connect_previous_match(move |_| {
            if let Some(bar) = weak.upgrade() {
                bar.step(Direction::Older);
            }
        });
        let weak = Rc::downgrade(self);
        self.entry.connect_next_match(move |_| {
            if let Some(bar) = weak.upgrade() {
                bar.step(Direction::Newer);
            }
        });
        let weak = Rc::downgrade(self);
        self.entry.connect_stop_search(move |_| {
            if let Some(bar) = weak.upgrade() {
                bar.close();
            }
        });

        // Shift+Enter = newer. SearchEntry's `activate` ignores modifiers, so
        // catch it before the entry does.
        let keys = EventControllerKey::new();
        keys.set_propagation_phase(PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _code, mods| {
            let is_enter = key == gtk4::gdk::Key::Return || key == gtk4::gdk::Key::KP_Enter;
            if is_enter && mods.contains(gtk4::gdk::ModifierType::SHIFT_MASK) {
                if let Some(bar) = weak.upgrade() {
                    bar.step(Direction::Newer);
                }
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        self.entry.add_controller(keys);

        for toggle in [&self.case_btn, &self.regex_btn] {
            let weak = Rc::downgrade(self);
            toggle.connect_toggled(move |_| {
                if let Some(bar) = weak.upgrade() {
                    bar.restart();
                }
            });
        }

        let weak = Rc::downgrade(self);
        older_btn.connect_clicked(move |_| {
            if let Some(bar) = weak.upgrade() {
                bar.step(Direction::Older);
            }
        });
        let weak = Rc::downgrade(self);
        newer_btn.connect_clicked(move |_| {
            if let Some(bar) = weak.upgrade() {
                bar.step(Direction::Newer);
            }
        });
        let weak = Rc::downgrade(self);
        close_btn.connect_clicked(move |_| {
            if let Some(bar) = weak.upgrade() {
                bar.close();
            }
        });
    }

    /// The query or options changed: search again from the bottom, so the
    /// first hit is the most recent one.
    fn restart(&self) {
        let Some(terminal) = self.prepare() else {
            return;
        };
        // VTE searches from the current selection; drop it so the search
        // starts from the end of the buffer instead of the previous match.
        terminal.unselect_all();
        self.find(&terminal, Direction::Older);
    }

    /// Enter / arrows: move to the next match in `dir`.
    fn step(&self, dir: Direction) {
        if let Some(terminal) = self.prepare() {
            self.find(&terminal, dir);
        }
    }

    /// Put the current query on the active terminal. Returns the terminal
    /// when there is something to search for.
    fn prepare(&self) -> Option<Terminal> {
        let terminal = (self.get_terminal)();
        // Switched pane or tab since the last search: clear the old highlight.
        let same = match (&terminal, self.searched_terminal()) {
            (Some(now), Some(before)) => *now == before,
            _ => false,
        };
        if !same {
            self.clear_searched();
        }
        let terminal = terminal?;

        let query = self.entry.text();
        if query.is_empty() {
            self.searched_query.borrow_mut().clear();
            terminal.search_set_regex(None, 0);
            self.set_status(None);
            return None;
        }

        let pattern = if self.regex_btn.is_active() {
            query.to_string()
        } else {
            escape_pattern(&query)
        };
        let mut flags = PCRE2_MULTILINE;
        if !self.case_btn.is_active() {
            flags |= PCRE2_CASELESS;
        }
        match Regex::for_search(&pattern, flags) {
            Ok(regex) => {
                terminal.search_set_regex(Some(&regex), 0);
                terminal.search_set_wrap_around(true);
                *self.searched_query.borrow_mut() = query.to_string();
                *self.searched.borrow_mut() = Some(terminal.downgrade());
                Some(terminal)
            }
            Err(_) => {
                self.searched_query.borrow_mut().clear();
                terminal.search_set_regex(None, 0);
                self.set_status(Some("Invalid regex"));
                None
            }
        }
    }

    fn find(&self, terminal: &Terminal, dir: Direction) {
        let found = match dir {
            Direction::Older => terminal.search_find_previous(),
            Direction::Newer => terminal.search_find_next(),
        };
        self.set_status(if found { None } else { Some("No matches") });
    }

    fn set_status(&self, message: Option<&str>) {
        match message {
            Some(text) => {
                self.status.set_text(text);
                self.status.set_visible(true);
                self.entry.add_css_class("error");
            }
            None => {
                self.status.set_visible(false);
                self.entry.remove_css_class("error");
            }
        }
    }

    fn searched_terminal(&self) -> Option<Terminal> {
        self.searched.borrow().as_ref().and_then(|w| w.upgrade())
    }

    fn clear_searched(&self) {
        self.searched_query.borrow_mut().clear();
        if let Some(terminal) = self.searched.borrow_mut().take().and_then(|w| w.upgrade()) {
            terminal.search_set_regex(None, 0);
        }
    }
}

fn selection_prefill(terminal: &Terminal) -> Option<String> {
    if !terminal.has_selection() {
        return None;
    }
    let text = terminal.text_selected(Format::Text)?.to_string();
    let text = text.trim();
    if text.is_empty() || text.contains('\n') || text.chars().count() > PREFILL_MAX_CHARS {
        return None;
    }
    Some(text.to_string())
}

/// Escape `text` so PCRE2 matches it literally.
fn escape_pattern(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 2);
    for ch in text.chars() {
        if matches!(
            ch,
            '\\' | '^' | '$' | '.' | '|' | '?' | '*' | '+' | '(' | ')' | '[' | ']' | '{' | '}'
        ) {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::escape_pattern;

    #[test]
    fn escapes_every_regex_metacharacter() {
        assert_eq!(escape_pattern(r"a.b*c"), r"a\.b\*c");
        assert_eq!(escape_pattern(r"(x|y)[0-9]{2}?"), r"\(x\|y\)\[0-9\]\{2\}\?");
        assert_eq!(escape_pattern(r"^$+\"), r"\^\$\+\\");
    }

    #[test]
    fn leaves_plain_text_and_unicode_alone() {
        assert_eq!(
            escape_pattern("error: file-not found"),
            "error: file-not found"
        );
        assert_eq!(escape_pattern("日本語 ✓"), "日本語 ✓");
    }
}
