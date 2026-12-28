//! Command palette (Ctrl+Shift+P): a box floating over the terminal that
//! lists every window action with its shortcut and runs the one you pick.

use gtk4::glib::{self, clone};
use gtk4::prelude::*;
use gtk4::{
    Align, Box as GtkBox, EventControllerKey, Label, ListBox, ListBoxRow, Orientation, PolicyType,
    PropagationPhase, ScrolledWindow, SearchEntry, SelectionMode,
};
use std::rc::Rc;

/// Title, window action, and the shortcut to show when the action has no
/// accelerator of its own (the key is handled by the terminal instead).
const COMMANDS: &[(&str, &str, &str)] = &[
    ("New Tab", "new-tab", ""),
    ("Close Tab", "close-tab", ""),
    ("Reopen Closed Tab", "reopen-tab", ""),
    ("Rename Tab…", "rename-tab", ""),
    ("Previous Tab", "prev-tab", ""),
    ("Next Tab", "next-tab", ""),
    ("Move Tab Left", "move-tab-left", ""),
    ("Move Tab Right", "move-tab-right", ""),
    ("Split Right", "split-right", ""),
    ("Split Down", "split-down", ""),
    ("Close Pane", "close-pane", ""),
    ("Maximize Pane (on/off)", "maximize-pane", ""),
    ("Focus Pane Left", "focus-pane-left", ""),
    ("Focus Pane Right", "focus-pane-right", ""),
    ("Focus Pane Up", "focus-pane-up", ""),
    ("Focus Pane Down", "focus-pane-down", ""),
    ("Broadcast Input to Panes", "broadcast", ""),
    ("Find in Scrollback…", "find", ""),
    ("Find in All Tabs…", "find-all", ""),
    ("Copy", "copy", ""),
    ("Paste", "paste", ""),
    ("Select All", "select-all", ""),
    ("Copy Last Command's Output", "copy-output", ""),
    ("Save Last Command", "save-command", ""),
    ("Saved Commands Panel", "saved-commands", ""),
    (
        "Quick Select (copy a URL, path or hash)",
        "quick-select",
        "",
    ),
    ("Copy Mode (select with the keyboard)", "copy-mode", ""),
    ("Ask…", "ask", ""),
    ("Explain Last Command", "explain", ""),
    ("Explain Last Failed Command", "explain-failure", ""),
    ("Go to Previous Failed Command", "previous-failure", ""),
    ("Settings…", "settings", ""),
    ("Quit", "quit", ""),
];

/// Widget name of a profile's row, followed by its index.
const PROFILE_ROW: &str = "profile:";
/// The same for a saved command.
const SAVED_ROW: &str = "saved:";

pub struct Palette {
    root: GtkBox,
    entry: SearchEntry,
    list: ListBox,
    scroll: ScrolledWindow,
    window: gtk4::ApplicationWindow,
}

impl Palette {
    pub fn build(window: &gtk4::ApplicationWindow) -> Rc<Self> {
        let root = GtkBox::new(Orientation::Vertical, 6);
        root.add_css_class("palette");
        root.set_halign(Align::Center);
        root.set_valign(Align::Start);
        root.set_margin_top(48);
        root.set_size_request(440, -1);
        root.set_visible(false);

        let entry = SearchEntry::new();
        entry.set_placeholder_text(Some("Type a command"));
        entry.add_css_class("palette-entry");
        root.append(&entry);

        let list = ListBox::new();
        list.add_css_class("palette-list");
        list.set_selection_mode(SelectionMode::Browse);
        for (title, action, hint) in COMMANDS {
            list.append(&command_row(title, action, hint));
        }
        let scroll = ScrolledWindow::new();
        scroll.set_policy(PolicyType::Never, PolicyType::Automatic);
        scroll.set_max_content_height(360);
        scroll.set_propagate_natural_height(true);
        scroll.set_child(Some(&list));
        root.append(&scroll);

        let palette = Rc::new(Self {
            root,
            entry,
            list,
            scroll,
            window: window.clone(),
        });

        let filter = palette.entry.clone();
        palette
            .list
            .set_filter_func(move |row| matches(&row_title(row), &filter.text()));

        // Not `search-changed`, which waits a moment: Enter right after typing
        // would run the row selected before.
        palette.entry.connect_changed(clone!(
            #[weak]
            palette,
            move |_| {
                palette.list.invalidate_filter();
                palette.select_first();
            }
        ));
        palette.entry.connect_activate(clone!(
            #[weak]
            palette,
            move |_| {
                if let Some(row) = palette.list.selected_row() {
                    palette.run(&row);
                }
            }
        ));
        palette.list.connect_row_activated(clone!(
            #[weak]
            palette,
            move |_, row| palette.run(row)
        ));

        // Arrows move through the list while typing; Escape closes.
        let keys = EventControllerKey::new();
        keys.set_propagation_phase(PropagationPhase::Capture);
        keys.connect_key_pressed(clone!(
            #[weak]
            palette,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, _| {
                use gtk4::gdk::Key;
                match key {
                    Key::Escape => palette.hide(),
                    Key::Down | Key::KP_Down => palette.move_selection(1),
                    Key::Up | Key::KP_Up => palette.move_selection(-1),
                    _ => return glib::Propagation::Proceed,
                }
                glib::Propagation::Stop
            }
        ));
        palette.root.add_controller(keys);

        // Clicking back into the terminal closes it. (Focus stays in the
        // entry while choosing; the list is only ever clicked.)
        palette.entry.connect_has_focus_notify(clone!(
            #[weak]
            palette,
            move |entry| {
                if !entry.has_focus() && palette.root.is_visible() {
                    palette.root.set_visible(false);
                }
            }
        ));

        palette
    }

    pub fn widget(&self) -> &GtkBox {
        &self.root
    }

    pub fn toggle(&self) {
        if self.root.is_visible() {
            self.hide();
        } else {
            self.show();
        }
    }

    fn show(&self) {
        self.refresh_shortcuts();
        self.entry.set_text("");
        self.list.invalidate_filter();
        self.root.set_visible(true);
        self.select_first();
        self.entry.grab_focus();
    }

    fn hide(&self) {
        self.root.set_visible(false);
        // Give focus back to the terminal the action is aimed at.
        let _ = WidgetExt::activate_action(&self.window, "win.focus-active", None);
    }

    fn run(&self, row: &ListBoxRow) {
        let action = row.widget_name().to_string();
        self.hide();
        for (prefix, target) in [
            (PROFILE_ROW, "win.open-profile"),
            (SAVED_ROW, "win.insert-command"),
        ] {
            if let Some(index) = action
                .strip_prefix(prefix)
                .and_then(|n| n.parse::<u32>().ok())
            {
                let _ = WidgetExt::activate_action(&self.window, target, Some(&index.to_variant()));
                return;
            }
        }
        let _ = WidgetExt::activate_action(&self.window, &format!("win.{action}"), None);
    }

    /// List these launch profiles after the window's own actions.
    /// Each profile's name and shortcut.
    pub fn set_profiles(&self, profiles: &[(String, String)]) {
        self.replace_rows(
            PROFILE_ROW,
            profiles.iter().map(|(name, shortcut)| {
                let shortcut = crate::shortcuts::label(shortcut);
                (format!("Open Profile: {name}"), shortcut)
            }),
        );
    }

    /// List the saved commands by name.
    pub fn set_saved_commands(&self, names: &[String]) {
        self.replace_rows(
            SAVED_ROW,
            names
                .iter()
                .map(|name| (format!("Saved Command: {name}"), String::new())),
        );
    }

    /// Replace the rows whose widget name starts with `prefix` by these
    /// titles and hints.
    fn replace_rows(&self, prefix: &str, rows: impl Iterator<Item = (String, String)>) {
        for row in self.rows(false) {
            if row.widget_name().starts_with(prefix) {
                self.list.remove(&row);
            }
        }
        for (index, (title, hint)) in rows.enumerate() {
            self.list
                .append(&command_row(&title, &format!("{prefix}{index}"), &hint));
        }
    }

    fn visible_rows(&self) -> Vec<ListBoxRow> {
        self.rows(true)
    }

    /// The list's rows; with `filtered`, only those the search shows.
    fn rows(&self, filtered: bool) -> Vec<ListBoxRow> {
        let mut rows = Vec::new();
        let mut child = self.list.first_child();
        while let Some(widget) = child {
            child = widget.next_sibling();
            if let Ok(row) = widget.downcast::<ListBoxRow>() {
                if !filtered || row.is_child_visible() {
                    rows.push(row);
                }
            }
        }
        rows
    }

    fn select_first(&self) {
        match self.visible_rows().first() {
            Some(row) => self.list.select_row(Some(row)),
            None => self.list.unselect_all(),
        }
    }

    fn move_selection(&self, step: i32) {
        let rows = self.visible_rows();
        if rows.is_empty() {
            return;
        }
        let current = self
            .list
            .selected_row()
            .and_then(|sel| rows.iter().position(|r| *r == sel))
            .unwrap_or(0) as i32;
        let next = (current + step).rem_euclid(rows.len() as i32) as usize;
        self.list.select_row(Some(&rows[next]));
        self.scroll_to(&rows[next]);
    }

    fn scroll_to(&self, row: &ListBoxRow) {
        let Some(bounds) = row.compute_bounds(&self.list) else {
            return;
        };
        let adjustment = self.scroll.vadjustment();
        let (top, bottom) = (bounds.y() as f64, (bounds.y() + bounds.height()) as f64);
        if top < adjustment.value() {
            adjustment.set_value(top);
        } else if bottom > adjustment.value() + adjustment.page_size() {
            adjustment.set_value(bottom - adjustment.page_size());
        }
    }

    /// Show each action's current accelerator, so the list never disagrees
    /// with the real shortcuts.
    fn refresh_shortcuts(&self) {
        let Some(app) = self.window.application() else {
            return;
        };
        for row in self.rows(false) {
            let action = row.widget_name();
            if action.starts_with(PROFILE_ROW) || action.starts_with(SAVED_ROW) {
                continue;
            }
            let Some(shortcut) = row
                .child()
                .and_then(|c| c.last_child())
                .and_downcast::<Label>()
            else {
                continue;
            };
            let accel = app
                .accels_for_action(&format!("win.{action}"))
                .first()
                .map(|accel| crate::shortcuts::label(accel))
                .unwrap_or_default();
            shortcut.set_text(&accel);
        }
    }
}

fn command_row(title: &str, action: &str, hint: &str) -> ListBoxRow {
    let row = ListBoxRow::new();
    row.set_widget_name(action);
    let content = GtkBox::new(Orientation::Horizontal, 12);
    content.add_css_class("palette-row");
    let label = Label::new(Some(title));
    label.set_xalign(0.0);
    label.set_hexpand(true);
    label.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    content.append(&label);
    let shortcut = Label::new(Some(hint));
    shortcut.add_css_class("palette-shortcut");
    content.append(&shortcut);
    row.set_child(Some(&content));
    row
}

/// The title a row shows.
fn row_title(row: &ListBoxRow) -> String {
    row.child()
        .and_then(|content| content.first_child())
        .and_downcast::<Label>()
        .map(|label| label.text().to_string())
        .unwrap_or_default()
}

/// Every word typed appears in the command's title (in any order, ignoring
/// case), so "tab ren" finds "Rename Tab…".
fn matches(title: &str, query: &str) -> bool {
    let title = title.to_lowercase();
    query
        .split_whitespace()
        .all(|word| title.contains(&word.to_lowercase()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_words_match_in_any_order() {
        assert!(matches("Rename Tab…", ""));
        assert!(matches("Rename Tab…", "tab ren"));
        assert!(matches("Split Right", "SPLIT r"));
        assert!(!matches("Split Right", "down"));
    }

    #[test]
    fn every_command_has_a_unique_action() {
        let mut actions: Vec<_> = COMMANDS.iter().map(|(_, a, _)| *a).collect();
        actions.sort();
        actions.dedup();
        assert_eq!(actions.len(), COMMANDS.len());
    }
}
