//! Saved commands: named command lines with blanks to fill in, picked from the
//! command palette and put at the prompt without running them.

use gtk4::glib::{self, clone};
use gtk4::prelude::*;
use gtk4::{
    Align, Box as GtkBox, Button, Entry, Label, Orientation, PolicyType, Popover, ScrolledWindow,
};
use serde::{Deserialize, Serialize};
use std::rc::Rc;
use vte4::prelude::*;
use vte4::Terminal;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedCommand {
    pub name: String,
    /// `{host}` is a blank to fill in; `{port=22}` starts with a value.
    pub command: String,
}

/// Tidy the list: no line breaks, no entries without a command, and a command
/// without a name is named after itself.
pub fn normalize(commands: &mut Vec<SavedCommand>) {
    for saved in commands.iter_mut() {
        saved.name = one_line(&saved.name);
        saved.command = one_line(&saved.command);
        if saved.name.is_empty() {
            saved.name = saved.command.clone();
        }
    }
    commands.retain(|saved| !saved.command.is_empty());
}

/// Add a command, or rename it if the same one is there already.
pub fn add(commands: &mut Vec<SavedCommand>, saved: SavedCommand) {
    let mut new = vec![saved];
    normalize(&mut new);
    for saved in new {
        match commands.iter_mut().find(|c| c.command == saved.command) {
            Some(known) => known.name = saved.name,
            None => commands.push(saved),
        }
    }
}

/// Put `new` in the place of `old`, or at the end if `old` is gone.
pub fn replace(commands: &mut Vec<SavedCommand>, old: &SavedCommand, new: SavedCommand) {
    match commands.iter_mut().find(|c| *c == old) {
        Some(place) => *place = new,
        None => commands.push(new),
    }
}

/// Take `saved` out of the list; returns where it was.
pub fn remove(commands: &mut Vec<SavedCommand>, saved: &SavedCommand) -> Option<usize> {
    let index = commands.iter().position(|c| c == saved)?;
    commands.remove(index);
    Some(index)
}

/// Without control characters, so nothing put at a prompt can run by itself.
fn one_line(text: &str) -> String {
    let text: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    text.trim().to_string()
}

#[derive(Debug, Clone, PartialEq)]
enum Part {
    Text(String),
    Blank { name: String, default: String },
}

/// Split a command into text and blanks. Only `{name}` and `{name=value}` are
/// blanks: the shell's own `${VAR}`, `{a,b}` and `{1..3}`, and templates such
/// as `{{.ID}}`, stay as they are.
fn parse(command: &str) -> Vec<Part> {
    let mut parts = Vec::new();
    let mut text = String::new();
    let mut rest = command;
    while let Some(open) = rest.find('{') {
        let (before, after) = rest.split_at(open);
        text.push_str(before);
        let blank = after[1..]
            .split_once('}')
            .filter(|(_, tail)| !tail.starts_with('}'))
            .filter(|_| !text.ends_with(['$', '{']))
            .and_then(|(inner, tail)| {
                let (name, default) = inner.split_once('=').unwrap_or((inner, ""));
                (is_name(name) && !default.contains('{')).then_some((name, default, tail))
            });
        match blank {
            Some((name, default, tail)) => {
                if !text.is_empty() {
                    parts.push(Part::Text(std::mem::take(&mut text)));
                }
                parts.push(Part::Blank {
                    name: name.to_string(),
                    default: default.to_string(),
                });
                rest = tail;
            }
            None => {
                text.push('{');
                rest = &after[1..];
            }
        }
    }
    text.push_str(rest);
    if !text.is_empty() {
        parts.push(Part::Text(text));
    }
    parts
}

fn is_name(name: &str) -> bool {
    name.starts_with(|c: char| c.is_alphabetic())
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '-')
}

/// The blanks to ask for, each once, with its starting value.
fn blanks(parts: &[Part]) -> Vec<(String, String)> {
    let mut found: Vec<(String, String)> = Vec::new();
    for part in parts {
        let Part::Blank { name, default } = part else {
            continue;
        };
        match found.iter_mut().find(|(known, _)| known == name) {
            Some((_, value)) if value.is_empty() => value.clone_from(default),
            Some(_) => {}
            None => found.push((name.clone(), default.clone())),
        }
    }
    found
}

/// The command with its blanks filled in; an empty one shows its name when
/// `mark_empty`, for the preview.
fn fill(parts: &[Part], values: &[(String, String)], mark_empty: bool) -> String {
    parts
        .iter()
        .map(|part| match part {
            Part::Text(text) => text.clone(),
            Part::Blank { name, .. } => {
                let value = values
                    .iter()
                    .find(|(known, _)| known == name)
                    .map(|(_, value)| one_line(value))
                    .unwrap_or_default();
                if value.is_empty() && mark_empty {
                    format!("{{{name}}}")
                } else {
                    value
                }
            }
        })
        .collect()
}

/// Put a saved command at the prompt, asking for its blanks first.
pub fn insert(terminal: &Terminal, saved: &SavedCommand) {
    use_command(terminal, saved, "Put at Prompt", |terminal, line| {
        terminal.paste_text(line)
    });
}

/// Run a saved command, asking for its blanks first.
pub fn run(terminal: &Terminal, saved: &SavedCommand) {
    use_command(terminal, saved, "Run", crate::terminal_tab::run_line);
}

/// Fill in the blanks of `saved` and hand the line to `finish_with`.
fn use_command(
    terminal: &Terminal,
    saved: &SavedCommand,
    button_label: &str,
    finish_with: fn(&Terminal, &str),
) {
    let parts = parse(&saved.command);
    let blanks = blanks(&parts);
    if blanks.is_empty() {
        finish_with(terminal, &fill(&parts, &[], false));
        terminal.grab_focus();
        return;
    }

    let form = GtkBox::new(Orientation::Vertical, 8);
    form.add_css_class("saved-command");
    let title = Label::new(Some(&saved.name));
    title.add_css_class("settings-row-title");
    title.set_xalign(0.0);
    form.append(&title);

    let mut fields = Vec::new();
    for (name, value) in &blanks {
        let label = Label::new(Some(name));
        label.add_css_class("settings-row-description");
        label.set_xalign(0.0);
        let entry = Entry::new();
        entry.set_text(value);
        entry.set_width_chars(36);
        let field = GtkBox::new(Orientation::Vertical, 2);
        field.append(&label);
        field.append(&entry);
        form.append(&field);
        fields.push((name.clone(), entry));
    }
    let preview = Label::new(None);
    preview.set_xalign(0.0);
    preview.set_yalign(0.0);
    preview.set_wrap(true);
    preview.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
    // Always the same size, scrolling if needed: a popover that grows while
    // open closes, and the rest of the typing would go to the shell.
    let preview_box = ScrolledWindow::new();
    preview_box.add_css_class("saved-command-preview");
    preview_box.set_policy(PolicyType::Never, PolicyType::Automatic);
    preview_box.set_size_request(380, 64);
    preview_box.set_child(Some(&preview));
    form.append(&preview_box);
    let button = Button::with_label(button_label);
    button.add_css_class("settings-btn");
    button.set_halign(Align::End);
    form.append(&button);

    let popover = form_popover(terminal, &form);

    let fields = Rc::new(fields);
    let values = Rc::new(clone!(
        #[strong]
        fields,
        move || -> Vec<(String, String)> {
            fields
                .iter()
                .map(|(name, entry)| (name.clone(), entry.text().to_string()))
                .collect()
        }
    ));
    let parts = Rc::new(parts);
    let show = Rc::new(clone!(
        #[strong]
        parts,
        #[strong]
        values,
        #[weak]
        preview,
        move || preview.set_text(&fill(&parts, &values(), true))
    ));
    show();
    // Enter goes to the first blank still empty, or finishes.
    let finish = Rc::new(clone!(
        #[strong]
        fields,
        #[weak]
        terminal,
        #[weak]
        popover,
        move || {
            let empty = fields.iter().find(|(_, e)| one_line(&e.text()).is_empty());
            if let Some((_, entry)) = empty {
                entry.grab_focus();
                return;
            }
            let text = fill(&parts, &values(), false);
            popover.popdown();
            finish_with(&terminal, &text);
        }
    ));
    for (_, entry) in fields.iter() {
        entry.connect_changed(clone!(
            #[strong]
            show,
            move |_| show()
        ));
        entry.connect_activate(clone!(
            #[strong]
            finish,
            move |_| finish()
        ));
    }
    button.connect_clicked(move |_| finish());

    popover.popup();
    if let Some((_, entry)) = fields.first() {
        entry.grab_focus();
        entry.select_region(0, -1);
    }
}

/// Show a form titled `title` for a command and its name, and hand the result
/// to `on_save`.
pub fn ask_to_save(
    terminal: &Terminal,
    title: &str,
    command: &str,
    known_name: &str,
    on_save: impl Fn(SavedCommand) + 'static,
) {
    let form = GtkBox::new(Orientation::Vertical, 8);
    form.add_css_class("saved-command");
    let title = Label::new(Some(title));
    title.add_css_class("settings-row-title");
    title.set_xalign(0.0);
    form.append(&title);

    let field = |label: &str, text: &str| {
        let label = Label::new(Some(label));
        label.add_css_class("settings-row-description");
        label.set_xalign(0.0);
        let entry = Entry::new();
        entry.set_text(text);
        entry.set_width_chars(48);
        let field = GtkBox::new(Orientation::Vertical, 2);
        field.append(&label);
        field.append(&entry);
        form.append(&field);
        entry
    };
    let name = field("Name", known_name);
    name.set_placeholder_text(Some("What it does"));
    let line = field("Command", &one_line(command));

    let hint = Label::new(None);
    hint.add_css_class("settings-row-description");
    hint.set_xalign(0.0);
    // One line whatever it says, so the popover keeps its size (see above).
    hint.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    hint.set_width_chars(1);
    hint.set_max_width_chars(1);
    hint.set_hexpand(true);
    form.append(&hint);
    let button = Button::with_label("Save");
    button.add_css_class("settings-btn");
    button.set_halign(Align::End);
    form.append(&button);

    let show = Rc::new(clone!(
        #[weak]
        line,
        #[weak]
        hint,
        #[weak]
        button,
        move || {
            let text = one_line(&line.text());
            button.set_sensitive(!text.is_empty());
            hint.set_text(&blanks_hint(&text));
        }
    ));
    show();
    line.connect_changed(move |_| show());

    let popover = form_popover(terminal, &form);
    let finish = Rc::new(clone!(
        #[weak]
        name,
        #[weak]
        line,
        #[weak]
        popover,
        move || {
            let saved = SavedCommand {
                name: name.text().to_string(),
                command: line.text().to_string(),
            };
            if one_line(&saved.command).is_empty() {
                line.grab_focus();
                return;
            }
            popover.popdown();
            on_save(saved);
        }
    ));
    for entry in [&name, &line] {
        entry.connect_activate(clone!(
            #[strong]
            finish,
            move |_| finish()
        ));
    }
    button.connect_clicked(move |_| finish());
    popover.popup();
    name.grab_focus();
}

fn blanks_hint(command: &str) -> String {
    let names: Vec<String> = blanks(&parse(command))
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    if names.is_empty() {
        "Write {host} in place of a part to fill in each time.".to_string()
    } else {
        format!("Asks each time for: {}", names.join(", "))
    }
}

/// A popover for `form` at the top of the pane, which gets focus back after.
fn form_popover(terminal: &Terminal, form: &GtkBox) -> Popover {
    let popover = Popover::new();
    popover.set_child(Some(form));
    popover.set_has_arrow(false);
    popover.set_parent(terminal);
    popover.set_position(gtk4::PositionType::Bottom);
    popover.set_pointing_to(Some(&gtk4::gdk::Rectangle::new(
        terminal.width() / 2,
        48,
        1,
        1,
    )));
    popover.connect_closed(clone!(
        #[weak]
        terminal,
        move |popover| {
            let popover = popover.clone();
            // Unparent after the close finishes.
            glib::idle_add_local_once(move || popover.unparent());
            terminal.grab_focus();
        }
    ));
    popover
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(command: &str) -> Vec<(String, String)> {
        blanks(&parse(command))
    }

    #[test]
    fn blanks_are_found_once_with_their_defaults() {
        let blank = |name: &str, value: &str| (name.to_string(), value.to_string());
        assert_eq!(
            names("ssh -p {port=22} {user}@{host} # {host}"),
            [blank("port", "22"), blank("user", ""), blank("host", "")]
        );
        assert_eq!(names("a {x} {x=1}"), [blank("x", "1")]);
        assert_eq!(names("cp {src}{dst}"), [blank("src", ""), blank("dst", "")]);
    }

    #[test]
    fn shell_and_template_braces_are_left_alone() {
        for command in [
            "echo ${HOME} $USER",
            "touch {a,b}.txt",
            "echo {1..3}",
            "find . -exec rm {} +",
            "docker ps --format '{{.ID}}' {{x}}",
            "awk '{print $1}'",
            "awk '{ print }'",
            "f() { ls; }",
            "echo {",
            "echo }{",
        ] {
            assert!(names(command).is_empty(), "{command}");
            assert_eq!(fill(&parse(command), &[], false), command);
        }
    }

    #[test]
    fn values_are_put_in_without_line_breaks() {
        let parts = parse("ssh {user}@{host}");
        let values = [
            ("user".to_string(), "me".to_string()),
            ("host".to_string(), "a.example\nrm -rf x".to_string()),
        ];
        assert_eq!(fill(&parts, &values, false), "ssh me@a.example rm -rf x");
        assert_eq!(fill(&parts, &values[..1], true), "ssh me@{host}");
    }

    #[test]
    fn saving_the_same_command_again_renames_it() {
        let saved = |name: &str, command: &str| SavedCommand {
            name: name.into(),
            command: command.into(),
        };
        let mut list = vec![saved("Logs", "tail -f x")];
        add(&mut list, saved("Watch", " tail -f x "));
        add(&mut list, saved("", "ls"));
        add(&mut list, saved("Nothing", " "));
        assert_eq!(list, [saved("Watch", "tail -f x"), saved("ls", "ls")]);
    }

    #[test]
    fn commands_are_replaced_and_removed_by_value() {
        let saved = |name: &str| SavedCommand {
            name: name.into(),
            command: name.into(),
        };
        let mut list = vec![saved("a"), saved("b"), saved("c")];
        replace(&mut list, &saved("b"), saved("B"));
        assert_eq!(list, [saved("a"), saved("B"), saved("c")]);
        assert_eq!(remove(&mut list, &saved("a")), Some(0));
        assert_eq!(remove(&mut list, &saved("a")), None);
        // Deleted in another window meanwhile: the edit isn't lost.
        replace(&mut list, &saved("a"), saved("A"));
        assert_eq!(list, [saved("B"), saved("c"), saved("A")]);
    }

    #[test]
    fn the_hint_names_the_blanks() {
        assert_eq!(
            blanks_hint("ssh {user}@{host}"),
            "Asks each time for: user, host"
        );
        assert!(blanks_hint("ls").starts_with("Write {host}"));
    }

    #[test]
    fn the_list_is_tidied() {
        let saved = |name: &str, command: &str| SavedCommand {
            name: name.into(),
            command: command.into(),
        };
        let mut list = vec![
            saved(" Logs ", "tail -f x\n"),
            saved("", "ls"),
            saved("x", " "),
        ];
        normalize(&mut list);
        assert_eq!(list, [saved("Logs", "tail -f x"), saved("ls", "ls")]);
    }
}
