//! The Settings window: a sidebar of pages, each a scrolling list of grouped
//! rows. Changes apply when you press Save; theme changes preview live.

use crate::profiles::{Arrangement, ExtraPane, Profile};
use crate::settings::{
    default_theme_id, theme_ids, theme_labels, AppSettings, ClipboardWrite, FONT_SIZE_MAX,
    FONT_SIZE_MIN, NOTIFY_AFTER_SECS_MAX,
};
use crate::shortcuts;
use crate::snippets::SavedCommand;
use crate::theme_editor::ThemeEditor;
use gtk4::glib::{self, clone};
use gtk4::prelude::*;
use gtk4::{
    Align, Box as GtkBox, Button, DropDown, Entry, EventControllerKey, EventControllerScroll,
    EventControllerScrollFlags, FontDialog, Label, ListScrollFlags, ListView, Orientation,
    PasswordEntry, PolicyType, ScrolledWindow, SpinButton, Stack, StackSidebar,
    StackTransitionType, Switch, Widget, Window,
};
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;

/// Open the Settings window.
///
/// - `on_preview` applies settings live (theme changes) without writing disk.
/// - `on_save` persists and applies the final settings.
pub fn open_settings_dialog(
    parent: &impl IsA<Window>,
    current: &AppSettings,
    on_preview: impl Fn(AppSettings) + 'static,
    on_save: impl Fn(AppSettings) + 'static,
) {
    let dialog = Window::builder()
        .title("Settings")
        .transient_for(parent)
        .modal(true)
        .default_width(760)
        .default_height(560)
        .build();
    dialog.add_css_class("settings-dialog");

    let pages = Stack::new();
    pages.set_transition_type(StackTransitionType::Crossfade);
    pages.set_transition_duration(120);
    pages.set_hexpand(true);
    pages.set_vexpand(true);

    // Appearance
    let theme_id_list = theme_ids();
    let theme_label_list = theme_labels();
    let theme_label_refs: Vec<&str> = theme_label_list.iter().map(String::as_str).collect();
    let theme_dropdown = DropDown::from_strings(&theme_label_refs);
    let light_dropdown = DropDown::from_strings(&theme_label_refs);
    for (dropdown, theme) in [
        (&theme_dropdown, &current.theme),
        (&light_dropdown, &current.light_theme),
    ] {
        let index = theme_id_list.iter().position(|id| id == theme).unwrap_or(0);
        dropdown.set_selected(index as u32);
        wire_theme_dropdown_wheel(dropdown);
        wire_theme_dropdown_scroll_to_active(dropdown);
    }
    let follow = switch(current.follow_system);
    // Which of the two themes the color rows show, and the other one's colors.
    let editing_light = Rc::new(Cell::new(current.uses_light_theme()));
    let editing = DropDown::from_strings(&["Dark theme", "Light theme"]);
    editing.set_selected(u32::from(editing_light.get()));
    let (edited, other) = if editing_light.get() {
        (&current.light_style, &current.style)
    } else {
        (&current.style, &current.light_style)
    };
    let other_style = Rc::new(RefCell::new(other.clone()));

    let font_family = Rc::new(RefCell::new(current.font_family.clone()));
    let font_button = font_picker(&dialog, &font_family);

    let size_spin = SpinButton::with_range(FONT_SIZE_MIN as f64, FONT_SIZE_MAX as f64, 1.0);
    size_spin.set_value(current.font_size as f64);
    size_spin.set_digits(0);

    let previous = current.clone();
    let on_preview = Rc::new(on_preview);
    let (colors, color_widgets) = ThemeEditor::build(
        edited,
        if editing_light.get() {
            &current.light_theme
        } else {
            &current.theme
        },
        clone!(
            #[strong]
            previous,
            #[strong]
            on_preview,
            move |style| {
                // Show the theme being edited, whatever the desktop's mode.
                let mut settings = previous.clone();
                settings.follow_system = false;
                settings.style = style.clone();
                on_preview(settings);
            }
        ),
    );
    let light_row = row(
        "Light theme",
        Some("Used while the desktop is in light mode"),
        &light_dropdown,
    );
    let editing_row = row(
        "Show and edit",
        Some("The theme shown now, whose colors are below"),
        &editing,
    );
    for row in [&light_row, &editing_row] {
        row.set_visible(current.follow_system);
    }
    let mut appearance = vec![group(
        None,
        &[
            row(
                "Theme",
                Some("Colors of the window and the terminal"),
                &theme_dropdown,
            ),
            row(
                "Follow light and dark mode",
                Some("Switch to a second theme while the desktop is in light mode"),
                &follow,
            ),
            light_row.clone(),
            editing_row.clone(),
            row(
                "Font",
                Some("Monospace fonts installed on this computer"),
                &font_button,
            ),
            row(
                "Font size",
                Some("Ctrl+= and Ctrl+- zoom one pane without changing this"),
                &size_spin,
            ),
        ],
    )];
    appearance.extend(color_widgets);
    add_page(&pages, "appearance", "Appearance", &appearance);

    // Terminal
    let separators = switch(current.prompt_separators);
    let results = switch(current.command_results);
    results.set_sensitive(current.prompt_separators);
    separators.connect_active_notify(clone!(
        #[weak]
        results,
        move |switch| results.set_sensitive(switch.is_active())
    ));
    let restore = switch(current.restore_session);
    let restore_output = switch(current.restore_output);
    restore_output.set_sensitive(current.restore_session);
    restore.connect_active_notify(clone!(
        #[weak]
        restore_output,
        move |switch| restore_output.set_sensitive(switch.is_active())
    ));
    let shortcuts = switch(current.show_shortcuts);
    let confirm_paste = switch(current.confirm_paste);
    let osc52_labels: Vec<&str> = ClipboardWrite::ALL.iter().map(|c| c.label()).collect();
    let osc52_dropdown = DropDown::from_strings(&osc52_labels);
    let osc52_index = ClipboardWrite::ALL
        .iter()
        .position(|c| *c == current.clipboard_write)
        .unwrap_or(0);
    osc52_dropdown.set_selected(osc52_index as u32);

    add_page(
        &pages,
        "terminal",
        "Terminal",
        &[
            group(
                None,
                &[
                    row(
                        "Line between commands",
                        Some("A thin line above each prompt"),
                        &separators,
                    ),
                    row(
                        "Command time and result",
                        Some("Shows on that line how long the command took, and turns it red if it failed. New bash, zsh and fish panes load a small hook for this; your shell's files aren't changed."),
                        &results,
                    ),
                ],
            ),
            group(
                Some("Startup"),
                &[
                    row(
                        "Restore tabs and splits",
                        Some("Reopen the last window's layout and folders. Windows started with a command or folder start fresh."),
                        &restore,
                    ),
                    row(
                        "Restore output and Ask chat",
                        Some("What each pane showed (up to 2,000 lines) and the Ask conversation. Kept on disk, readable only by you, from closing until the next start."),
                        &restore_output,
                    ),
                    row(
                        "Show shortcuts",
                        Some("A short list with the logo when the first window opens. Run el-terminal --shortcuts to see it any time."),
                        &shortcuts,
                    ),
                ],
            ),
            group(
                Some("Clipboard"),
                &[
                    row(
                        "Ask before risky pastes",
                        Some("Show the text first when it has several lines, sudo, or hidden characters. Full-screen programs such as vim are left alone."),
                        &confirm_paste,
                    ),
                    row(
                        "Programs copying",
                        Some("When a program sets your clipboard itself (OSC 52), e.g. vim or tmux over SSH. Your own Ctrl+Shift+C is never blocked."),
                        &osc52_dropdown,
                    ),
                ],
            ),
        ],
    );

    // Notifications
    let notify = switch(current.notify_finished_commands);
    let notify_spin = SpinButton::with_range(1.0, NOTIFY_AFTER_SECS_MAX as f64, 1.0);
    notify_spin.set_value(current.notify_after_secs as f64);
    notify_spin.set_digits(0);
    notify_spin.set_sensitive(current.notify_finished_commands);
    notify.connect_active_notify(clone!(
        #[weak]
        notify_spin,
        move |switch| notify_spin.set_sensitive(switch.is_active())
    ));
    let bell = switch(current.notify_bell);

    add_page(
        &pages,
        "notifications",
        "Notifications",
        &[
            group(
                None,
                &[
                    row(
                        "Finished commands",
                        Some("When a command ends in a tab you're not looking at"),
                        &notify,
                    ),
                    row(
                        "Only after (seconds)",
                        Some("Shorter commands never notify"),
                        &notify_spin,
                    ),
                    row(
                        "Terminal bell",
                        Some("When a program rings the bell in another tab"),
                        &bell,
                    ),
                ],
            ),
            hint("Each marks its tab. A desktop notification is also sent while the window is in the background."),
        ],
    );

    // Keyboard
    let (keyboard, keyboard_content) = KeyboardPage::build(&dialog, &pages, &current.shortcuts);
    add_page(&pages, "keyboard", "Keyboard", &keyboard_content);

    // Profiles
    let (profiles, profiles_content) = ProfilesPage::build(&dialog, &current.profiles, &keyboard);
    add_page(&pages, "profiles", "Profiles", &profiles_content);

    // Saved commands
    let (saved, saved_content) = SavedCommandsPage::build(&current.saved_commands);
    add_page(&pages, "commands", "Saved Commands", &saved_content);

    // Ask AI
    let endpoint_entry = entry(&current.llm_endpoint, "https://api.openai.com/v1");
    let key_entry = PasswordEntry::new();
    key_entry.set_text(&current.llm_api_key);
    key_entry.set_show_peek_icon(true);
    key_entry.set_hexpand(true);
    let model_entry = entry(&current.llm_model, "gpt-4o-mini");
    let prefix_entry = entry(&current.ask_prefix, "??");
    let share_ctx = switch(current.ask_share_terminal_context);

    add_page(
        &pages,
        "ask",
        "Ask AI",
        &[
            group(
                Some("Provider"),
                &[
                    stacked_row("Endpoint", Some("Any OpenAI-compatible API base, ending in /v1"), &endpoint_entry),
                    stacked_row("API key", None, &key_entry),
                    stacked_row("Model", None, &model_entry),
                ],
            ),
            group(
                Some("Using Ask"),
                &[
                    row(
                        "Shell prefix",
                        Some("Type this, a question, and Enter at the prompt"),
                        &prefix_entry,
                    ),
                    row(
                        "Share terminal context",
                        Some("Send the folder, tab title and recent output with every question"),
                        &share_ctx,
                    ),
                ],
            ),
            hint("Explain (Ctrl+Shift+E) always sends the command it explains and that command's output."),
        ],
    );

    let sidebar = StackSidebar::new();
    sidebar.set_stack(&pages);
    sidebar.add_css_class("settings-sidebar");
    sidebar.set_size_request(170, -1);

    let main = GtkBox::new(Orientation::Vertical, 0);
    main.append(&pages);

    let cancel = Button::with_label("Cancel");
    cancel.add_css_class("settings-btn");
    let save = Button::with_label("Save");
    save.add_css_class("settings-btn");
    save.add_css_class("settings-btn-primary");
    let buttons = GtkBox::new(Orientation::Horizontal, 8);
    buttons.set_halign(Align::End);
    buttons.set_hexpand(true);
    buttons.append(&cancel);
    buttons.append(&save);
    let action_bar = GtkBox::new(Orientation::Horizontal, 0);
    action_bar.add_css_class("settings-bar");
    action_bar.append(&buttons);

    main.append(&action_bar);
    let root = GtkBox::new(Orientation::Horizontal, 0);
    root.append(&sidebar);
    root.append(&main);
    dialog.set_child(Some(&root));
    dialog.set_default_widget(Some(&save));

    let committed = Rc::new(Cell::new(false));

    // Connect after set_selected so the initial value does not fire a preview.
    // A new theme starts over from its own colors.
    // Picking a theme shows it, so its slot becomes the one being edited.
    let edit_slot = Rc::new(clone!(
        #[strong]
        colors,
        #[strong]
        editing_light,
        #[strong]
        other_style,
        #[weak]
        theme_dropdown,
        #[weak]
        light_dropdown,
        move |light: bool| {
            if editing_light.replace(light) == light {
                return;
            }
            let style = other_style.replace(colors.style());
            let dropdown = if light {
                &light_dropdown
            } else {
                &theme_dropdown
            };
            colors.load_style(&selected_theme(dropdown), &style);
        }
    ));
    for (dropdown, light) in [(&theme_dropdown, false), (&light_dropdown, true)] {
        dropdown.connect_selected_notify(clone!(
            #[strong]
            colors,
            #[weak]
            editing,
            move |dropdown| {
                editing.set_selected(u32::from(light));
                colors.load_theme(&selected_theme(dropdown));
            }
        ));
    }
    editing.connect_selected_notify(clone!(
        #[strong]
        edit_slot,
        move |editing| edit_slot(editing.selected() == 1)
    ));
    follow.connect_active_notify(clone!(
        #[weak]
        light_row,
        #[weak]
        editing_row,
        #[weak]
        editing,
        move |follow| {
            light_row.set_visible(follow.is_active());
            editing_row.set_visible(follow.is_active());
            if !follow.is_active() {
                editing.set_selected(0);
            }
        }
    ));

    // Closing any other way than Save puts the old theme back.
    dialog.connect_close_request(clone!(
        #[strong]
        previous,
        #[strong]
        on_preview,
        #[strong]
        committed,
        move |_| {
            if !committed.get() {
                on_preview(previous.clone());
            }
            glib::Propagation::Proceed
        }
    ));

    cancel.connect_clicked(clone!(
        #[weak]
        dialog,
        move |_| dialog.close()
    ));

    let escape = EventControllerKey::new();
    escape.connect_key_pressed(clone!(
        #[weak]
        dialog,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |_, key, _, _| {
            if key == gtk4::gdk::Key::Escape {
                dialog.close();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        }
    ));
    dialog.add_controller(escape);

    save.connect_clicked(clone!(
        #[weak]
        dialog,
        move |_| {
            let mut settings = previous.clone();
            settings.theme = selected_theme(&theme_dropdown);
            settings.light_theme = selected_theme(&light_dropdown);
            settings.follow_system = follow.is_active();
            let (style, light_style) = if editing_light.get() {
                (other_style.borrow().clone(), colors.style())
            } else {
                (colors.style(), other_style.borrow().clone())
            };
            settings.style = style;
            settings.light_style = light_style;
            settings.font_size = size_spin.value() as u32;
            settings.font_family = font_family.borrow().clone();
            settings.llm_endpoint = endpoint_entry.text().to_string();
            settings.llm_api_key = key_entry.text().to_string();
            settings.llm_model = model_entry.text().to_string();
            settings.ask_prefix = prefix_entry.text().to_string();
            settings.ask_share_terminal_context = share_ctx.is_active();
            settings.restore_session = restore.is_active();
            settings.restore_output = restore_output.is_active();
            settings.notify_finished_commands = notify.is_active();
            settings.notify_after_secs = notify_spin.value() as u32;
            settings.notify_bell = bell.is_active();
            settings.show_shortcuts = shortcuts.is_active();
            settings.prompt_separators = separators.is_active();
            settings.command_results = results.is_active();
            settings.shortcuts = keyboard.overrides();
            settings.profiles = profiles.profiles();
            settings.saved_commands = saved.commands();
            settings.confirm_paste = confirm_paste.is_active();
            // A key a window action uses opens that action, not the profile.
            for profile in &mut settings.profiles {
                if shortcuts::conflict("", &profile.shortcut, &settings.shortcuts).is_some() {
                    profile.shortcut.clear();
                }
            }
            settings.clipboard_write = ClipboardWrite::ALL
                .get(osc52_dropdown.selected() as usize)
                .copied()
                .unwrap_or_default();
            settings.normalize();
            committed.set(true);
            on_save(settings);
            dialog.close();
        }
    ));

    dialog.present();
}

fn selected_theme(dropdown: &DropDown) -> String {
    theme_ids()
        .get(dropdown.selected() as usize)
        .cloned()
        .unwrap_or_else(default_theme_id)
}

/// A button showing the font family (in that font, when it is installed) that
/// opens a chooser listing only monospace families. GTK's own font button
/// shows "None" for a family that isn't installed, which hides the setting.
fn font_picker(parent: &Window, family: &Rc<RefCell<String>>) -> Button {
    let button = Button::with_label(&family.borrow());
    if let Some(label) = button.child().and_downcast::<Label>() {
        label.set_xalign(0.0);
    }
    button.add_css_class("settings-font");
    show_font(&button, &family.borrow());
    let parent = parent.downgrade();
    let family = family.clone();
    button.connect_clicked(move |button| {
        let dialog = FontDialog::new();
        dialog.set_title("Terminal font");
        let filter = gtk4::CustomFilter::new(|item| {
            item.downcast_ref::<pango::FontFamily>()
                .is_some_and(|family| family.is_monospace())
        });
        dialog.set_filter(Some(&filter));
        let initial = button
            .pango_context()
            .list_families()
            .into_iter()
            .find(|f| f.name().eq_ignore_ascii_case(&family.borrow()));
        let family = family.clone();
        let button = button.downgrade();
        dialog.choose_family(
            parent.upgrade().as_ref(),
            initial.as_ref(),
            None::<&gtk4::gio::Cancellable>,
            move |chosen| {
                let (Ok(chosen), Some(button)) = (chosen, button.upgrade()) else {
                    return;
                };
                let name = chosen.name().to_string();
                button.set_label(&name);
                show_font(&button, &name);
                *family.borrow_mut() = name;
            },
        );
    });
    button
}

/// Draw the button's label in `family`.
fn show_font(button: &Button, family: &str) {
    if let Some(label) = button.child().and_downcast::<Label>() {
        let attrs = pango::AttrList::new();
        let mut font = pango::FontDescription::new();
        font.set_family(family);
        attrs.insert(pango::AttrFontDesc::new(&font));
        label.set_attributes(Some(&attrs));
    }
}

/// A page in the sidebar: a title over its groups, scrolling when it is taller
/// than the window.
fn add_page(stack: &Stack, name: &str, title: &str, children: &[Widget]) {
    let content = GtkBox::new(Orientation::Vertical, 18);
    content.add_css_class("settings-page");
    let heading = Label::new(Some(title));
    heading.add_css_class("settings-title");
    heading.set_xalign(0.0);
    content.append(&heading);
    for child in children {
        content.append(child);
    }
    let scroll = ScrolledWindow::new();
    scroll.set_policy(PolicyType::Never, PolicyType::Automatic);
    scroll.set_child(Some(&content));
    stack.add_titled(&scroll, Some(name), title);
}

/// Rows in a rounded card, with an optional heading above it.
pub(crate) fn group(title: Option<&str>, rows: &[Widget]) -> Widget {
    let outer = GtkBox::new(Orientation::Vertical, 8);
    if let Some(title) = title {
        let label = Label::new(Some(title));
        label.add_css_class("settings-group-title");
        label.set_xalign(0.0);
        outer.append(&label);
    }
    let card = GtkBox::new(Orientation::Vertical, 0);
    card.add_css_class("settings-group");
    for row in rows {
        card.append(row);
    }
    outer.append(&card);
    outer.upcast()
}

/// A title and optional description on the left, the control on the right.
fn row(title: &str, description: Option<&str>, control: &impl IsA<Widget>) -> Widget {
    let row = GtkBox::new(Orientation::Horizontal, 16);
    row.add_css_class("settings-row");
    let text = labels(title, description);
    text.set_hexpand(true);
    row.append(&text);
    let control = control.as_ref();
    control.set_valign(Align::Center);
    control.set_hexpand(false);
    if !control.is::<Switch>() {
        control.set_size_request(220, -1);
    }
    row.append(control);
    row.upcast()
}

/// Like `row`, with the control under the labels at full width: for long text
/// fields such as URLs and keys.
fn stacked_row(title: &str, description: Option<&str>, control: &impl IsA<Widget>) -> Widget {
    let row = GtkBox::new(Orientation::Vertical, 8);
    row.add_css_class("settings-row");
    row.append(&labels(title, description));
    row.append(control);
    row.upcast()
}

fn labels(title: &str, description: Option<&str>) -> GtkBox {
    let text = GtkBox::new(Orientation::Vertical, 2);
    text.set_valign(Align::Center);
    let title = Label::new(Some(title));
    title.add_css_class("settings-row-title");
    title.set_xalign(0.0);
    text.append(&title);
    if let Some(description) = description {
        let label = Label::new(Some(description));
        label.add_css_class("settings-row-description");
        label.set_xalign(0.0);
        label.set_wrap(true);
        label.set_max_width_chars(40);
        text.append(&label);
    }
    text
}

pub(crate) fn hint(text: &str) -> Widget {
    let label = Label::new(Some(text));
    label.add_css_class("settings-hint");
    label.set_wrap(true);
    label.set_xalign(0.0);
    label.upcast()
}

fn switch(active: bool) -> Switch {
    let switch = Switch::new();
    switch.set_active(active);
    switch
}

fn entry(text: &str, placeholder: &str) -> Entry {
    let entry = Entry::new();
    entry.set_text(text);
    entry.set_placeholder_text(Some(placeholder));
    entry.set_hexpand(true);
    entry
}

/// Mouse wheel over the closed theme dropdown cycles the selection (and live preview).
fn wire_theme_dropdown_wheel(dropdown: &DropDown) {
    let scroll = EventControllerScroll::new(
        EventControllerScrollFlags::VERTICAL | EventControllerScrollFlags::DISCRETE,
    );
    scroll.connect_scroll(clone!(
        #[weak]
        dropdown,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |_, _dx, dy| {
            let n = dropdown.model().map(|m| m.n_items()).unwrap_or(0);
            if n == 0 {
                return glib::Propagation::Proceed;
            }
            let cur = dropdown.selected();
            if dy > 0.0 && cur + 1 < n {
                dropdown.set_selected(cur + 1);
                return glib::Propagation::Stop;
            }
            if dy < 0.0 && cur > 0 {
                dropdown.set_selected(cur - 1);
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        }
    ));
    dropdown.add_controller(scroll);
}

/// When the dropdown popover opens, scroll the list so the active theme is visible.
fn wire_theme_dropdown_scroll_to_active(dropdown: &DropDown) {
    let wired = Rc::new(Cell::new(false));
    let try_wire = clone!(
        #[weak]
        dropdown,
        #[strong]
        wired,
        move || {
            if wired.get() {
                return;
            }
            let Some(list) = find_descendant::<ListView>(&dropdown) else {
                return;
            };
            wired.set(true);
            list.connect_map(clone!(
                #[weak]
                dropdown,
                move |list| {
                    let pos = dropdown.selected();
                    let list = list.clone();
                    // Wait a frame so the list has a size before scrolling.
                    glib::idle_add_local_once(move || {
                        list.scroll_to(pos, ListScrollFlags::FOCUS | ListScrollFlags::SELECT, None);
                    });
                }
            ));
        }
    );

    try_wire();
    if !wired.get() {
        dropdown.connect_realize(clone!(
            #[strong]
            try_wire,
            move |_| try_wire()
        ));
        glib::idle_add_local_once(try_wire);
    }
}

fn find_descendant<T: IsA<Widget>>(root: &impl IsA<Widget>) -> Option<T> {
    let mut stack = Vec::new();
    if let Some(child) = root.first_child() {
        stack.push(child);
    }
    while let Some(widget) = stack.pop() {
        if let Ok(typed) = widget.clone().downcast::<T>() {
            return Some(typed);
        }
        let mut child = widget.first_child();
        while let Some(c) = child {
            let next = c.next_sibling();
            stack.push(c);
            child = next;
        }
    }
    None
}

/// The fields of one profile.
struct ProfileCard {
    widget: Widget,
    name: Entry,
    folder: Entry,
    command: Entry,
    arrangement: DropDown,
    /// Folder and command of each extra pane, with its row.
    panes: Rc<RefCell<Vec<(Widget, Entry, Entry)>>>,
    shortcut: Rc<ShortcutButton>,
}

/// A button showing a shortcut; click it, then press keys to change it.
struct ShortcutButton {
    button: Button,
    accel: RefCell<String>,
    recording: Cell<bool>,
    message: Label,
}

impl ShortcutButton {
    /// `taken` names what else uses a key, if anything.
    fn build(accel: &str, taken: impl Fn(&str) -> Option<String> + 'static) -> Rc<Self> {
        let button = Button::new();
        button.add_css_class("settings-shortcut");
        button.set_size_request(180, -1);
        let message = Label::new(None);
        message.add_css_class("settings-hint");
        message.add_css_class("settings-message");
        message.set_wrap(true);
        message.set_xalign(0.0);
        message.set_visible(false);
        message.connect_label_notify(|label| label.set_visible(!label.label().is_empty()));
        let this = Rc::new(Self {
            button,
            accel: RefCell::new(accel.to_string()),
            recording: Cell::new(false),
            message,
        });
        this.button.connect_clicked(clone!(
            #[weak]
            this,
            move |_| {
                this.recording.set(true);
                this.message.set_text("");
                this.refresh();
            }
        ));
        this.button.connect_has_focus_notify(clone!(
            #[weak]
            this,
            move |button| {
                if !button.has_focus() && this.recording.replace(false) {
                    this.refresh();
                }
            }
        ));
        let keys = EventControllerKey::new();
        keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
        keys.connect_key_pressed(clone!(
            #[weak]
            this,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |controller, key, code, mods| {
                if !this.recording.get() {
                    return glib::Propagation::Proceed;
                }
                let display = controller.widget().map(|w| WidgetExt::display(&w));
                this.on_key(display.as_ref(), key, code, mods, &taken);
                glib::Propagation::Stop
            }
        ));
        this.button.add_controller(keys);
        this.refresh();
        this
    }

    fn on_key(
        &self,
        display: Option<&gtk4::gdk::Display>,
        key: gtk4::gdk::Key,
        code: u32,
        mods: gtk4::gdk::ModifierType,
        taken: &dyn Fn(&str) -> Option<String>,
    ) {
        use gtk4::gdk::Key;
        let plain = shortcuts::significant(mods).is_empty();
        if key == Key::Escape && plain {
            self.recording.set(false);
            self.refresh();
            return;
        }
        if matches!(key, Key::BackSpace | Key::Delete) && plain {
            self.accel.borrow_mut().clear();
            self.recording.set(false);
            self.refresh();
            return;
        }
        let Some(accel) = shortcuts::accel_from_press(display, key, code, mods) else {
            return;
        };
        if !shortcuts::is_usable(&accel) {
            self.message.set_text(
                "Hold Ctrl, Alt or Super with the key, so typing still reaches the shell.",
            );
            return;
        }
        if shortcuts::is_reserved(&accel) {
            self.message.set_text(&format!(
                "{} is kept for zoom or jumping between commands. Try another key.",
                shortcuts::label(&accel)
            ));
            return;
        }
        if let Some(other) = taken(&accel) {
            self.message.set_text(&format!(
                "{} is already used by {other}. Try another key.",
                shortcuts::label(&accel)
            ));
            return;
        }
        self.message
            .set_text(&shortcuts::shell_warning(&accel).unwrap_or_default());
        *self.accel.borrow_mut() = accel;
        self.recording.set(false);
        self.refresh();
    }

    fn refresh(&self) {
        if self.recording.get() {
            self.button.set_label("Press keys…");
            self.button.add_css_class("recording");
            return;
        }
        self.button.remove_css_class("recording");
        let accel = self.accel.borrow();
        if accel.is_empty() {
            self.button.set_label("None");
            self.button.add_css_class("unset");
        } else {
            self.button.set_label(&shortcuts::label(&accel));
            self.button.remove_css_class("unset");
        }
    }
}

/// The Saved Commands page: a card per command, and a button to add one.
struct SavedCommandsPage {
    list: GtkBox,
    /// Each card with its name and command.
    cards: RefCell<Vec<(Widget, Entry, Entry)>>,
}

impl SavedCommandsPage {
    fn build(current: &[SavedCommand]) -> (Rc<Self>, Vec<Widget>) {
        let page = Rc::new(Self {
            list: GtkBox::new(Orientation::Vertical, 18),
            cards: RefCell::new(Vec::new()),
        });
        for saved in current {
            page.add(saved);
        }
        let add = Button::with_label("Add Command");
        add.add_css_class("settings-btn");
        add.set_halign(Align::Start);
        add.connect_clicked(clone!(
            #[strong]
            page,
            move |_| {
                page.add(&SavedCommand::default()).grab_focus();
            }
        ));
        let content = vec![
            hint("Pick a saved command in the command palette to put it at the prompt, or run it from the Saved Commands panel (Ctrl+Shift+S). Write {host} for a blank to fill in, or {port=22} to start with a value. Put spaces inside other braces, as in awk '{ print }'."),
            page.list.clone().upcast(),
            add.upcast(),
        ];
        (page, content)
    }

    /// Append a card; returns its name field.
    fn add(self: &Rc<Self>, saved: &SavedCommand) -> Entry {
        let name = entry(&saved.name, "Container logs");
        let command = entry(
            &saved.command,
            "docker logs -f --tail {lines=100} {container}",
        );
        let remove = Button::with_label("Remove Command");
        remove.add_css_class("settings-btn");
        remove.set_halign(Align::End);
        let buttons = GtkBox::new(Orientation::Vertical, 0);
        buttons.add_css_class("settings-row");
        buttons.append(&remove);
        let widget = group(
            None,
            &[
                stacked_row("Name", None, &name),
                stacked_row("Command", None, &command),
                buttons.upcast(),
            ],
        );
        self.list.append(&widget);
        remove.connect_clicked(clone!(
            #[weak(rename_to = page)]
            self,
            #[weak]
            widget,
            move |_| {
                page.list.remove(&widget);
                page.cards
                    .borrow_mut()
                    .retain(|(card, _, _)| *card != widget);
            }
        ));
        self.cards
            .borrow_mut()
            .push((widget, name.clone(), command));
        name
    }

    fn commands(&self) -> Vec<SavedCommand> {
        self.cards
            .borrow()
            .iter()
            .map(|(_, name, command)| SavedCommand {
                name: name.text().to_string(),
                command: command.text().to_string(),
            })
            .collect()
    }
}

/// The Profiles page: a card per launch profile, and a button to add one.
struct ProfilesPage {
    dialog: glib::WeakRef<Window>,
    list: GtkBox,
    cards: RefCell<Vec<ProfileCard>>,
    /// For keys the window's own actions use.
    keyboard: Rc<KeyboardPage>,
}

impl ProfilesPage {
    fn build(
        dialog: &Window,
        current: &[Profile],
        keyboard: &Rc<KeyboardPage>,
    ) -> (Rc<Self>, Vec<Widget>) {
        let page = Rc::new(Self {
            dialog: dialog.downgrade(),
            list: GtkBox::new(Orientation::Vertical, 18),
            cards: RefCell::new(Vec::new()),
            keyboard: keyboard.clone(),
        });
        for profile in current {
            page.add(profile);
        }
        let weak = Rc::downgrade(&page);
        *keyboard.release_profile_key.borrow_mut() =
            Some(Box::new(move |accel| weak.upgrade()?.release(accel)));
        let add = Button::with_label("Add Profile");
        add.add_css_class("settings-btn");
        add.set_halign(Align::Start);
        // Strong: the button keeps the page alive as long as the dialog.
        add.connect_clicked(clone!(
            #[strong]
            page,
            move |_| {
                let name = page.add(&Profile::default());
                name.grab_focus();
            }
        ));
        let content = vec![
            hint("A profile opens a named tab: one or more panes, each in a folder, with a command typed at its prompt, such as an SSH login or a dev server. Open one from the command palette, the menu, its shortcut, or with el-terminal --profile NAME."),
            page.list.clone().upcast(),
            add.upcast(),
        ];
        (page, content)
    }

    /// Take `accel` from the profile using it, for a window action; its name.
    fn release(&self, accel: &str) -> Option<String> {
        let cards = self.cards.borrow();
        let card = cards
            .iter()
            .find(|card| shortcuts::same(&card.shortcut.accel.borrow(), accel))?;
        card.shortcut.accel.borrow_mut().clear();
        card.shortcut.message.set_text("");
        card.shortcut.refresh();
        let name = card.name.text().to_string();
        Some(if name.is_empty() {
            "without a name".into()
        } else {
            name
        })
    }

    /// What uses `accel` other than the profile with this button.
    fn taken(&self, accel: &str, own: &Rc<ShortcutButton>) -> Option<String> {
        if let Some(action) = shortcuts::conflict("", accel, &self.keyboard.overrides()) {
            return Some(shortcuts::title(action).to_string());
        }
        self.cards
            .borrow()
            .iter()
            .filter(|card| !Rc::ptr_eq(&card.shortcut, own))
            .find(|card| shortcuts::same(&card.shortcut.accel.borrow(), accel))
            .map(|card| {
                let name = card.name.text();
                if name.is_empty() {
                    "another profile".to_string()
                } else {
                    format!("the profile {name}")
                }
            })
    }

    /// Append a card; returns its name field.
    fn add(self: &Rc<Self>, profile: &Profile) -> Entry {
        let name = entry(&profile.name, "Server");
        let folder = entry(&profile.folder, "Home folder");
        let command = entry(&profile.command, "ssh me@example.com");
        let folder_row = self.folder_field(&folder);

        let weak_page = Rc::downgrade(self);
        let own: Rc<RefCell<Option<std::rc::Weak<ShortcutButton>>>> = Rc::default();
        let shortcut = ShortcutButton::build(
            &profile.shortcut,
            clone!(
                #[strong]
                own,
                move |accel| {
                    let page = weak_page.upgrade()?;
                    let own = own.borrow().as_ref()?.upgrade()?;
                    page.taken(accel, &own)
                }
            ),
        );
        *own.borrow_mut() = Some(Rc::downgrade(&shortcut));

        let labels: Vec<&str> = Arrangement::ALL.iter().map(|a| a.label()).collect();
        let arrangement = DropDown::from_strings(&labels);
        let index = Arrangement::ALL
            .iter()
            .position(|a| *a == profile.arrangement)
            .unwrap_or(0);
        arrangement.set_selected(index as u32);

        let pane_list = GtkBox::new(Orientation::Vertical, 0);
        let panes: Rc<RefCell<Vec<(Widget, Entry, Entry)>>> = Rc::default();
        let arrangement_row = row(
            "Arrangement",
            Some("How the panes share the tab"),
            &arrangement,
        );
        let add_pane = Button::with_label("Add Pane");
        add_pane.add_css_class("settings-btn");
        add_pane.set_halign(Align::Start);
        let remove = Button::with_label("Remove Profile");
        remove.add_css_class("settings-btn");
        let buttons = GtkBox::new(Orientation::Horizontal, 8);
        buttons.add_css_class("settings-row");
        let spacer = GtkBox::new(Orientation::Horizontal, 0);
        spacer.set_hexpand(true);
        buttons.append(&add_pane);
        buttons.append(&spacer);
        buttons.append(&remove);

        let shortcut_row = GtkBox::new(Orientation::Vertical, 6);
        shortcut_row.append(&row(
            "Shortcut",
            Some("Opens it from anywhere in the window. Backspace turns it off."),
            &shortcut.button,
        ));
        shortcut_row.append(&shortcut.message);

        let widget = group(
            None,
            &[
                stacked_row("Name", None, &name),
                stacked_row("Folder", None, &folder_row),
                stacked_row("Command", Some("Leave empty for just a shell"), &command),
                shortcut_row.upcast(),
                pane_list.clone().upcast(),
                arrangement_row.clone(),
                buttons.upcast(),
            ],
        );
        self.list.append(&widget);

        let add_pane_row = clone!(
            #[weak(rename_to = page)]
            self,
            #[strong]
            panes,
            #[weak]
            pane_list,
            #[weak]
            arrangement_row,
            #[upgrade_or]
            None,
            move |pane: &ExtraPane| {
                let folder = entry(&pane.folder, "Same folder");
                let command = entry(&pane.command, "Command");
                let fields = GtkBox::new(Orientation::Horizontal, 6);
                fields.append(&page.folder_field(&folder));
                fields.append(&command);
                let drop = Button::from_icon_name("window-close-symbolic");
                drop.add_css_class("settings-btn");
                drop.set_tooltip_text(Some("Remove this pane"));
                fields.append(&drop);
                let number = panes.borrow().len() + 2;
                let line = stacked_row(&format!("Pane {number}"), None, &fields);
                pane_list.append(&line);
                panes
                    .borrow_mut()
                    .push((line.clone(), folder, command.clone()));
                arrangement_row.set_visible(true);
                drop.connect_clicked(clone!(
                    #[strong]
                    panes,
                    #[weak]
                    pane_list,
                    #[weak]
                    line,
                    #[weak]
                    arrangement_row,
                    move |_| {
                        pane_list.remove(&line);
                        panes.borrow_mut().retain(|(w, _, _)| *w != line);
                        arrangement_row.set_visible(!panes.borrow().is_empty());
                    }
                ));
                Some(command)
            }
        );
        for pane in &profile.panes {
            add_pane_row(pane);
        }
        arrangement_row.set_visible(!profile.panes.is_empty());
        add_pane.connect_clicked(move |_| {
            if let Some(command) = add_pane_row(&ExtraPane::default()) {
                command.grab_focus();
            }
        });

        remove.connect_clicked(clone!(
            #[weak(rename_to = page)]
            self,
            #[weak]
            widget,
            move |_| {
                page.list.remove(&widget);
                page.cards.borrow_mut().retain(|card| card.widget != widget);
            }
        ));

        self.cards.borrow_mut().push(ProfileCard {
            widget,
            name: name.clone(),
            folder,
            command,
            arrangement,
            panes,
            shortcut,
        });
        name
    }

    /// A folder entry with a button that opens a folder chooser.
    fn folder_field(&self, folder: &Entry) -> GtkBox {
        let browse = Button::from_icon_name("folder-open-symbolic");
        browse.add_css_class("settings-btn");
        browse.set_tooltip_text(Some("Choose a folder"));
        let field = GtkBox::new(Orientation::Horizontal, 6);
        field.set_hexpand(true);
        field.append(folder);
        field.append(&browse);
        let dialog = self.dialog.clone();
        browse.connect_clicked(clone!(
            #[weak]
            folder,
            move |_| {
                let chooser = gtk4::FileDialog::new();
                chooser.set_title("Folder");
                let start = Profile {
                    folder: folder.text().to_string(),
                    ..Profile::default()
                };
                if let Some(dir) = start.directory().filter(|dir| dir.is_dir()) {
                    chooser.set_initial_folder(Some(&gtk4::gio::File::for_path(dir)));
                }
                chooser.select_folder(
                    dialog.upgrade().as_ref(),
                    None::<&gtk4::gio::Cancellable>,
                    move |chosen| {
                        if let Some(path) = chosen.ok().and_then(|file| file.path()) {
                            folder.set_text(&path.to_string_lossy());
                        }
                    },
                );
            }
        ));
        field
    }

    fn profiles(&self) -> Vec<Profile> {
        self.cards
            .borrow()
            .iter()
            .map(|card| Profile {
                name: card.name.text().to_string(),
                folder: card.folder.text().to_string(),
                command: card.command.text().to_string(),
                panes: card
                    .panes
                    .borrow()
                    .iter()
                    .map(|(_, folder, command)| ExtraPane {
                        folder: folder.text().to_string(),
                        command: command.text().to_string(),
                    })
                    .collect(),
                arrangement: Arrangement::ALL
                    .get(card.arrangement.selected() as usize)
                    .copied()
                    .unwrap_or_default(),
                shortcut: card.shortcut.accel.borrow().clone(),
            })
            .collect()
    }
}

/// One row on the Keyboard page.
struct ShortcutRow {
    action: &'static str,
    button: Button,
    reset: Button,
}

/// Takes a key from whatever profile has it, returning the profile's name.
type ReleaseKey = Box<dyn Fn(&str) -> Option<String>>;

/// The Keyboard page: every window action with its shortcut. Click a
/// shortcut, then press the new keys; Backspace turns it off, Escape cancels.
struct KeyboardPage {
    overrides: RefCell<BTreeMap<String, Vec<String>>>,
    rows: Vec<ShortcutRow>,
    /// Index of the row waiting for a key press.
    recording: Cell<Option<usize>>,
    message: Label,
    /// Takes a key from the launch profile using it; returns its name.
    release_profile_key: RefCell<Option<ReleaseKey>>,
}

impl KeyboardPage {
    fn build(
        dialog: &Window,
        pages: &Stack,
        current: &BTreeMap<String, Vec<String>>,
    ) -> (Rc<Self>, Vec<Widget>) {
        let mut rows = Vec::new();
        let mut widgets = Vec::new();
        for (action, title, _) in shortcuts::ACTIONS {
            let button = Button::new();
            button.add_css_class("settings-shortcut");
            let reset = Button::from_icon_name("edit-undo-symbolic");
            reset.add_css_class("settings-shortcut-reset");
            reset.set_tooltip_text(Some("Back to the default"));
            reset.set_valign(Align::Center);
            let controls = GtkBox::new(Orientation::Horizontal, 6);
            controls.append(&reset);
            controls.append(&button);
            button.set_size_request(180, -1);
            let line = GtkBox::new(Orientation::Horizontal, 16);
            line.add_css_class("settings-row");
            let text = labels(title, None);
            text.set_hexpand(true);
            line.append(&text);
            controls.set_valign(Align::Center);
            line.append(&controls);
            widgets.push(line.upcast::<Widget>());
            rows.push(ShortcutRow {
                action,
                button,
                reset,
            });
        }

        let message = Label::new(None);
        message.add_css_class("settings-hint");
        message.add_css_class("settings-message");
        // Hidden while empty, so it takes no room at the top of the page.
        message.connect_label_notify(|label| label.set_visible(!label.label().is_empty()));
        message.set_visible(false);
        message.set_wrap(true);
        message.set_xalign(0.0);

        let page = Rc::new(Self {
            overrides: RefCell::new(current.clone()),
            rows,
            recording: Cell::new(None),
            message,
            release_profile_key: RefCell::new(None),
        });

        for (index, row) in page.rows.iter().enumerate() {
            row.button.connect_clicked(clone!(
                #[weak]
                page,
                move |_| page.start_recording(index)
            ));
            row.reset.connect_clicked(clone!(
                #[weak]
                page,
                move |_| {
                    let action = page.rows[index].action;
                    page.recording.set(None);
                    page.overrides.borrow_mut().remove(action);
                    let defaults = shortcuts::defaults_for(action);
                    let taken = page.take_from_others(action, &defaults);
                    page.message.set_text(&taken.unwrap_or_default());
                    page.refresh();
                }
            ));
        }

        // Capture phase, so the key reaches us before Escape closes the
        // window or Enter presses Save.
        let keys = EventControllerKey::new();
        keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
        keys.connect_key_pressed(clone!(
            #[weak]
            page,
            #[weak]
            dialog,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, code, mods| {
                if page.recording.get().is_none() {
                    return glib::Propagation::Proceed;
                }
                let display = WidgetExt::display(&dialog);
                page.on_key(Some(&display), key, code, mods);
                glib::Propagation::Stop
            }
        ));
        dialog.add_controller(keys);

        // Leaving the shortcut (another page, another field) stops recording,
        // so keys typed elsewhere are never taken as a shortcut.
        dialog.connect_focus_widget_notify(clone!(
            #[weak]
            page,
            move |dialog| {
                let Some(index) = page.recording.get() else {
                    return;
                };
                let button = page.rows[index].button.clone().upcast::<Widget>();
                if gtk4::prelude::GtkWindowExt::focus(dialog).as_ref() != Some(&button) {
                    page.cancel();
                }
            }
        ));
        pages.connect_visible_child_notify(clone!(
            #[weak]
            page,
            move |_| page.cancel()
        ));

        let reset_all = Button::with_label("Reset All");
        reset_all.add_css_class("settings-btn");
        reset_all.set_halign(Align::Start);
        reset_all.connect_clicked(clone!(
            #[weak]
            page,
            move |_| {
                page.overrides.borrow_mut().clear();
                page.recording.set(None);
                page.message.set_text("");
                page.refresh();
            }
        ));

        page.refresh();
        let content = vec![
            page.message.clone().upcast(),
            group(None, &widgets),
            hint("Click a shortcut and press the new keys. Backspace turns it off; Escape cancels. Zoom (Ctrl+= / Ctrl+-) and prompt jumps (Ctrl+Shift+Up / Down) are fixed."),
            reset_all.upcast(),
        ];
        (page, content)
    }

    fn cancel(&self) {
        if self.recording.take().is_some() {
            self.refresh();
        }
    }

    /// Remove `accels` from every other action that uses one of them. The
    /// message to show, if any were taken.
    fn take_from_others(&self, action: &str, accels: &[String]) -> Option<String> {
        let mut overrides = self.overrides.borrow_mut();
        let mut notes = Vec::new();
        for accel in accels {
            if let Some(other) = shortcuts::conflict(action, accel, &overrides) {
                let kept: Vec<String> = shortcuts::accels_for(other, &overrides)
                    .into_iter()
                    .filter(|a| !shortcuts::same(a, accel))
                    .collect();
                overrides.insert(other.to_string(), kept);
                notes.push(format!(
                    "{} was used by {}, which no longer has it.",
                    shortcuts::label(accel),
                    shortcuts::title(other)
                ));
            }
        }
        drop(overrides);
        if let Some(release) = self.release_profile_key.borrow().as_ref() {
            for accel in accels {
                if let Some(name) = release(accel) {
                    notes.push(format!(
                        "{} was used by the profile {name}, which no longer has it.",
                        shortcuts::label(accel)
                    ));
                }
            }
        }
        (!notes.is_empty()).then(|| notes.join(" "))
    }

    fn start_recording(&self, index: usize) {
        self.recording.set(Some(index));
        self.message.set_text("");
        self.refresh();
    }

    fn on_key(
        &self,
        display: Option<&gtk4::gdk::Display>,
        key: gtk4::gdk::Key,
        code: u32,
        mods: gtk4::gdk::ModifierType,
    ) {
        use gtk4::gdk::Key;
        let Some(index) = self.recording.get() else {
            return;
        };
        let action = self.rows[index].action;
        let plain = shortcuts::significant(mods).is_empty();
        if key == Key::Escape && plain {
            self.recording.set(None);
            self.refresh();
            return;
        }
        if matches!(key, Key::BackSpace | Key::Delete) && plain {
            self.overrides
                .borrow_mut()
                .insert(action.to_string(), Vec::new());
            self.recording.set(None);
            self.message.set_text(&format!(
                "{} has no shortcut now.",
                shortcuts::title(action)
            ));
            self.refresh();
            return;
        }
        // A modifier on its own: keep waiting for the rest.
        let Some(accel) = shortcuts::accel_from_press(display, key, code, mods) else {
            return;
        };
        if !shortcuts::is_usable(&accel) {
            self.message.set_text(
                "Hold Ctrl, Alt or Super with the key, so typing still reaches the shell.",
            );
            return;
        }
        if shortcuts::is_reserved(&accel) {
            self.message.set_text(&format!(
                "{} is kept for zoom or jumping between commands. Try another key.",
                shortcuts::label(&accel)
            ));
            return;
        }
        let taken = self.take_from_others(action, std::slice::from_ref(&accel));
        self.overrides
            .borrow_mut()
            .insert(action.to_string(), vec![accel.clone()]);
        self.recording.set(None);
        let notes: Vec<String> = [taken, shortcuts::shell_warning(&accel)]
            .into_iter()
            .flatten()
            .collect();
        self.message.set_text(&notes.join(" "));
        self.refresh();
    }

    fn refresh(&self) {
        let overrides = self.overrides.borrow();
        for (index, row) in self.rows.iter().enumerate() {
            if self.recording.get() == Some(index) {
                row.button.set_label("Press keys…");
                row.button.add_css_class("recording");
            } else {
                let accels = shortcuts::accels_for(row.action, &overrides);
                let text = accels
                    .first()
                    .map(|a| shortcuts::label(a))
                    .filter(|l| !l.is_empty())
                    .unwrap_or_else(|| "None".into());
                row.button.set_label(&text);
                row.button.remove_css_class("recording");
                if accels.is_empty() {
                    row.button.add_css_class("unset");
                } else {
                    row.button.remove_css_class("unset");
                }
            }
            row.reset
                .set_opacity(if overrides.contains_key(row.action) {
                    1.0
                } else {
                    0.0
                });
            row.reset.set_sensitive(overrides.contains_key(row.action));
        }
    }

    fn overrides(&self) -> BTreeMap<String, Vec<String>> {
        self.overrides.borrow().clone()
    }
}
