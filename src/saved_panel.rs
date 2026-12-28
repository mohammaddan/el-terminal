//! Side panel listing the saved commands, to run, insert, edit or delete them.
//! Hidden until asked for, like the Ask panel.

use crate::snippets::SavedCommand;
use gtk4::glib::{self, clone};
use gtk4::prelude::*;
use gtk4::{
    Align, Box as GtkBox, Button, EventControllerKey, Label, Orientation, PolicyType,
    PropagationPhase, ScrolledWindow, SearchEntry,
};
use std::cell::RefCell;
use std::rc::Rc;

/// What a button in the panel asks the window to do. Commands are passed by
/// value: their place in the list may have changed in another window.
#[derive(Debug, Clone)]
pub enum Request {
    Add,
    Run(SavedCommand),
    /// Put it at the prompt without running it.
    Insert(SavedCommand),
    Edit(SavedCommand),
    Delete(SavedCommand),
    /// Put a deleted command back at this place in the list.
    Restore(usize, SavedCommand),
    Close,
}

type Handler = Rc<dyn Fn(Request)>;

pub struct SavedPanel {
    root: GtkBox,
    filter: SearchEntry,
    list: GtkBox,
    empty: Label,
    notice: GtkBox,
    notice_text: Label,
    undo: Button,
    /// The commands listed, each with its row.
    rows: RefCell<Vec<(SavedCommand, GtkBox)>>,
    deleted: RefCell<Option<(usize, SavedCommand)>>,
    handler: RefCell<Option<Handler>>,
}

impl SavedPanel {
    pub fn build() -> Rc<Self> {
        let root = GtkBox::new(Orientation::Vertical, 10);
        root.add_css_class("ask-panel");
        root.add_css_class("saved-panel");
        root.set_size_request(300, -1);
        root.set_hexpand(false);
        root.set_vexpand(true);
        root.set_halign(Align::End);
        root.set_visible(false);

        let title = Label::new(Some("Saved Commands"));
        title.add_css_class("ask-title");
        title.set_hexpand(true);
        title.set_xalign(0.0);
        let add = icon_button("list-add-symbolic", "Add a command");
        let close = icon_button("window-close-symbolic", "Close");
        let header = GtkBox::new(Orientation::Horizontal, 8);
        header.append(&title);
        header.append(&add);
        header.append(&close);
        root.append(&header);

        let filter = SearchEntry::new();
        filter.set_placeholder_text(Some("Filter"));
        root.append(&filter);

        let notice_text = Label::new(None);
        notice_text.add_css_class("ask-status");
        notice_text.set_hexpand(true);
        notice_text.set_xalign(0.0);
        notice_text.set_wrap(true);
        notice_text.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
        notice_text.set_max_width_chars(1);
        let undo = text_button("Undo", "Put the command back");
        let notice = GtkBox::new(Orientation::Horizontal, 8);
        notice.append(&notice_text);
        notice.append(&undo);
        notice.set_visible(false);
        root.append(&notice);

        let empty = Label::new(None);
        empty.add_css_class("ask-text");
        empty.set_wrap(true);
        empty.set_max_width_chars(1);
        empty.set_hexpand(true);
        empty.set_xalign(0.0);
        let list = GtkBox::new(Orientation::Vertical, 8);
        let content = GtkBox::new(Orientation::Vertical, 0);
        content.append(&empty);
        content.append(&list);
        let scroll = ScrolledWindow::new();
        scroll.set_policy(PolicyType::Never, PolicyType::Automatic);
        scroll.set_vexpand(true);
        scroll.set_child(Some(&content));
        root.append(&scroll);

        let panel = Rc::new(Self {
            root,
            filter,
            list,
            empty,
            notice,
            notice_text,
            undo,
            rows: RefCell::new(Vec::new()),
            deleted: RefCell::new(None),
            handler: RefCell::new(None),
        });
        panel.apply_filter();

        for (button, request) in [(&add, Request::Add), (&close, Request::Close)] {
            button.connect_clicked(clone!(
                #[weak]
                panel,
                move |_| panel.send(request.clone())
            ));
        }
        panel.undo.connect_clicked(clone!(
            #[weak]
            panel,
            move |_| {
                let deleted = panel.deleted.take();
                panel.notice.set_visible(false);
                if let Some((index, saved)) = deleted {
                    panel.send(Request::Restore(index, saved));
                }
            }
        ));
        panel.filter.connect_changed(clone!(
            #[weak]
            panel,
            move |_| panel.apply_filter()
        ));
        let keys = EventControllerKey::new();
        keys.set_propagation_phase(PropagationPhase::Capture);
        keys.connect_key_pressed(clone!(
            #[weak]
            panel,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, _| {
                if key == gtk4::gdk::Key::Escape {
                    panel.send(Request::Close);
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            }
        ));
        panel.root.add_controller(keys);
        panel
    }

    pub fn widget(&self) -> &GtkBox {
        &self.root
    }

    pub fn connect_request(&self, handler: impl Fn(Request) + 'static) {
        *self.handler.borrow_mut() = Some(Rc::new(handler));
    }

    fn send(&self, request: Request) {
        let handler = self.handler.borrow().clone();
        if let Some(handler) = handler {
            handler(request);
        }
    }

    pub fn is_visible(&self) -> bool {
        self.root.get_visible()
    }

    /// Show the panel with the filter ready to type in, or hide it.
    pub fn set_visible(&self, visible: bool) {
        self.root.set_visible(visible);
        if visible {
            self.filter.set_text("");
            self.filter.grab_focus();
        } else {
            self.deleted.take();
            self.notice.set_visible(false);
        }
    }

    /// Say something above the list, such as why saving failed.
    pub fn notify(&self, text: &str) {
        self.deleted.take();
        self.undo.set_visible(false);
        self.notice_text.set_text(text);
        self.notice.set_visible(!text.is_empty());
    }

    /// Offer to undo deleting `saved`, which was at `index`.
    pub fn offer_undo(&self, index: usize, saved: SavedCommand) {
        self.notify(&format!("Deleted “{}”", saved.name));
        self.undo.set_visible(true);
        *self.deleted.borrow_mut() = Some((index, saved));
    }

    /// List these commands.
    pub fn show(self: &Rc<Self>, commands: &[SavedCommand]) {
        // Settings are applied often; keep the rows when nothing changed.
        let same = {
            let rows = self.rows.borrow();
            rows.len() == commands.len()
                && rows.iter().zip(commands).all(|((old, _), new)| old == new)
        };
        if same {
            return;
        }
        for (_, row) in self.rows.take() {
            self.list.remove(&row);
        }
        let rows = commands
            .iter()
            .map(|saved| {
                let row = self.row(saved);
                self.list.append(&row);
                (saved.clone(), row)
            })
            .collect();
        *self.rows.borrow_mut() = rows;
        self.apply_filter();
    }

    fn row(self: &Rc<Self>, saved: &SavedCommand) -> GtkBox {
        let row = GtkBox::new(Orientation::Vertical, 6);
        row.add_css_class("ask-command-row");
        // Named after itself: once is enough.
        if saved.name != saved.command {
            let name = Label::new(Some(&saved.name));
            name.add_css_class("saved-panel-name");
            name.set_xalign(0.0);
            name.set_ellipsize(gtk4::pango::EllipsizeMode::End);
            name.set_tooltip_text(Some(&saved.name));
            row.append(&name);
        }
        let command = Label::new(Some(&saved.command));
        command.add_css_class("ask-command-text");
        command.set_xalign(0.0);
        command.set_wrap(true);
        command.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
        command.set_max_width_chars(1);
        command.set_hexpand(true);
        command.set_lines(3);
        command.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        command.set_tooltip_text(Some(&saved.command));
        row.append(&command);

        let run = text_button("Run", "Run it now, in place of anything half typed");
        run.add_css_class("ask-run");
        let insert = text_button("Insert", "Put it at the prompt without running it");
        let edit = icon_button("document-edit-symbolic", "Edit");
        let delete = icon_button("user-trash-symbolic", "Delete");
        let spacer = GtkBox::new(Orientation::Horizontal, 0);
        spacer.set_hexpand(true);
        let buttons = GtkBox::new(Orientation::Horizontal, 6);
        buttons.append(&run);
        buttons.append(&insert);
        buttons.append(&spacer);
        buttons.append(&edit);
        buttons.append(&delete);
        row.append(&buttons);

        for (button, request) in [
            (&run, Request::Run(saved.clone())),
            (&insert, Request::Insert(saved.clone())),
            (&edit, Request::Edit(saved.clone())),
            (&delete, Request::Delete(saved.clone())),
        ] {
            button.connect_clicked(clone!(
                #[weak(rename_to = panel)]
                self,
                move |_| panel.send(request.clone())
            ));
        }
        row
    }

    fn apply_filter(&self) {
        let filter = self.filter.text();
        let rows = self.rows.borrow();
        let mut any = false;
        for (saved, row) in rows.iter() {
            let shown = matches(saved, &filter);
            row.set_visible(shown);
            any |= shown;
        }
        self.empty.set_visible(!any);
        self.empty.set_text(if rows.is_empty() {
            "Nothing saved yet. Right-click a command you ran and choose Save Command…, or press + above."
        } else {
            "No saved command matches."
        });
    }
}

/// Whether every word typed is in the name or the command.
fn matches(saved: &SavedCommand, filter: &str) -> bool {
    let text = format!("{} {}", saved.name, saved.command).to_lowercase();
    filter
        .to_lowercase()
        .split_whitespace()
        .all(|word| text.contains(word))
}

fn text_button(label: &str, tooltip: &str) -> Button {
    let button = Button::with_label(label);
    button.add_css_class("ask-explain");
    button.set_tooltip_text(Some(tooltip));
    button.set_focus_on_click(false);
    button
}

fn icon_button(icon: &str, tooltip: &str) -> Button {
    let button = Button::from_icon_name(icon);
    button.add_css_class("ask-close");
    button.set_tooltip_text(Some(tooltip));
    button.set_focus_on_click(false);
    button
}

/// The title bar button that opens the panel.
pub fn build_button() -> Button {
    let button = Button::with_label("Saved");
    button.add_css_class("ask-btn");
    button.set_tooltip_text(Some("Saved commands"));
    button.set_focus_on_click(false);
    button.set_action_name(Some("win.saved-commands"));
    button
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_filter_looks_at_names_and_commands() {
        let saved = SavedCommand {
            name: "Container logs".into(),
            command: "docker logs -f {container}".into(),
        };
        assert!(matches(&saved, ""));
        assert!(matches(&saved, "DOCKER cont"));
        assert!(!matches(&saved, "docker ps"));
    }
}
