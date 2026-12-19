//! The Settings window: a sidebar of pages, each a scrolling list of grouped
//! rows. Changes apply when you press Save; theme changes preview live.

use crate::settings::{
    default_theme_id, theme_ids, theme_labels, AppSettings, ClipboardWrite, FONT_SIZE_MAX,
    FONT_SIZE_MIN, NOTIFY_AFTER_SECS_MAX,
};
use gtk4::glib::{self, clone};
use gtk4::prelude::*;
use gtk4::{
    Align, Box as GtkBox, Button, DropDown, Entry, EventControllerKey, EventControllerScroll,
    EventControllerScrollFlags, FontDialog, Label, ListScrollFlags,
    ListView, Orientation, PasswordEntry, PolicyType, ScrolledWindow, SpinButton, Stack,
    StackSidebar, StackTransitionType, Switch, Widget, Window,
};
use std::cell::{Cell, RefCell};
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
    let theme_idx = theme_id_list
        .iter()
        .position(|id| id == &current.theme)
        .unwrap_or(0) as u32;
    theme_dropdown.set_selected(theme_idx);
    wire_theme_dropdown_wheel(&theme_dropdown);
    wire_theme_dropdown_scroll_to_active(&theme_dropdown);

    let font_family = Rc::new(RefCell::new(current.font_family.clone()));
    let font_button = font_picker(&dialog, &font_family);

    let size_spin = SpinButton::with_range(FONT_SIZE_MIN as f64, FONT_SIZE_MAX as f64, 1.0);
    size_spin.set_value(current.font_size as f64);
    size_spin.set_digits(0);

    add_page(
        &pages,
        "appearance",
        "Appearance",
        &[group(
            None,
            &[
                row("Theme", Some("Colors of the window and the terminal"), &theme_dropdown),
                row("Font", Some("Monospace fonts installed on this computer"), &font_button),
                row(
                    "Font size",
                    Some("Ctrl+= and Ctrl+- zoom one pane without changing this"),
                    &size_spin,
                ),
            ],
        )],
    );

    // Terminal
    let separators = switch(current.prompt_separators);
    let restore = switch(current.restore_session);
    let shortcuts = switch(current.show_shortcuts);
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
                &[row(
                    "Line between commands",
                    Some("A thin line above each prompt"),
                    &separators,
                )],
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
                        "Show shortcuts",
                        Some("A short list in the first tab of the first window"),
                        &shortcuts,
                    ),
                ],
            ),
            group(
                Some("Clipboard"),
                &[row(
                    "Programs copying",
                    Some("When a program sets your clipboard itself (OSC 52), e.g. vim or tmux over SSH. Your own Ctrl+Shift+C is never blocked."),
                    &osc52_dropdown,
                )],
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

    let previous = current.clone();
    let committed = Rc::new(Cell::new(false));
    let on_preview = Rc::new(on_preview);

    // Connect after set_selected so the initial value does not fire a preview.
    theme_dropdown.connect_selected_notify(clone!(
        #[strong]
        previous,
        #[strong]
        on_preview,
        move |dropdown| {
            let mut settings = previous.clone();
            settings.apply_theme_preset(&selected_theme(dropdown));
            on_preview(settings);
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
            let theme = selected_theme(&theme_dropdown);
            if theme != settings.theme {
                settings.apply_theme_preset(&theme);
            }
            settings.font_size = size_spin.value() as u32;
            settings.font_family = font_family.borrow().clone();
            settings.llm_endpoint = endpoint_entry.text().to_string();
            settings.llm_api_key = key_entry.text().to_string();
            settings.llm_model = model_entry.text().to_string();
            settings.ask_prefix = prefix_entry.text().to_string();
            settings.ask_share_terminal_context = share_ctx.is_active();
            settings.restore_session = restore.is_active();
            settings.notify_finished_commands = notify.is_active();
            settings.notify_after_secs = notify_spin.value() as u32;
            settings.notify_bell = bell.is_active();
            settings.show_shortcuts = shortcuts.is_active();
            settings.prompt_separators = separators.is_active();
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
fn group(title: Option<&str>, rows: &[Widget]) -> Widget {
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

fn hint(text: &str) -> Widget {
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
        glib::idle_add_local_once(move || try_wire());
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
