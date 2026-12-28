use crate::ask::{self, AskPanel};
use crate::chrome::{self, ChromeBackground};
use crate::context_menu;
use crate::copy_mode;
use crate::find_all;
use crate::launch;
use crate::notify;
use crate::palette;
use crate::paste;
use crate::profiles;
use crate::prompt_marks;
use crate::pty_bridge::FinishedCommand;
use crate::quick_select;
use crate::saved_panel::{Request, SavedPanel};
use crate::search_bar::{self, SearchBar};
use crate::session::{self, Node, Session, SplitDirection, TabLayout};
use crate::settings::AppSettings;
use crate::settings_ui;
use crate::shortcuts;
use crate::tab_bar;
use crate::terminal_links;
use crate::terminal_tab::{self, SpawnOpts};
use crate::welcome;
use gtk4::gdk::{self, Key, ModifierType};
use gtk4::gio;
use gtk4::glib::{self, clone};
use gtk4::prelude::*;
use gtk4::{
    Application, ApplicationWindow, Box as GtkBox, CssProvider, EventControllerKey,
    EventControllerMotion, EventControllerScroll, EventControllerScrollFlags, EventSequenceState,
    GestureClick, Orientation, Overlay, Paned, PropagationPhase, Stack, StackTransitionType,
    Widget, STYLE_PROVIDER_PRIORITY_APPLICATION,
};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::env;
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};
use vte4::prelude::*;
use vte4::Terminal;

struct Pane {
    id: u32,
    terminal: Terminal,
}

struct Tab {
    name: String,
    root: Widget,
    panes: Vec<Pane>,
    focused: Cell<u32>,
    pill: GtkBox,
    label: gtk4::Label,
    /// A name the user gave the tab. While set, the terminal's title is not shown.
    custom_title: RefCell<Option<String>>,
    /// Typing in one pane of this tab types in all of them.
    broadcast: Cell<bool>,
    /// When this tab last sent a desktop notification, to pace bells.
    last_notified: Cell<Option<Instant>>,
    /// Set while one pane fills the tab.
    maximized: RefCell<Option<Maximized>>,
}

/// One pane filling its tab: the other sides of the splits around it are
/// hidden, and come back when it ends.
struct Maximized {
    pane: u32,
    hidden: Vec<Widget>,
    /// Divider positions from before, since a split with a hidden side has
    /// none of its own (for saving the layout meanwhile).
    ratios: Vec<(Paned, f64)>,
}

/// A closed tab, to open again where it was.
struct ClosedTab {
    index: usize,
    layout: TabLayout,
}

/// Closed tabs kept for Reopen Closed Tab.
const MAX_CLOSED_TABS: usize = 20;
/// Movement before a press on a tab becomes a drag.
const TAB_DRAG_THRESHOLD: f64 = 8.0;

impl Tab {
    /// Show the terminal's title, unless the user named the tab.
    fn show_title(&self, terminal_title: &str) {
        if self.custom_title.borrow().is_none() {
            self.label.set_text(terminal_title);
        }
    }

    /// Mark the tab and its panes while it broadcasts.
    fn show_broadcast(&self) {
        let on = self.broadcast.get();
        let mark = |widget: &Widget| {
            if on {
                widget.add_css_class("broadcasting");
            } else {
                widget.remove_css_class("broadcasting");
            }
        };
        mark(self.pill.upcast_ref());
        for pane in &self.panes {
            mark(pane.terminal.upcast_ref());
        }
    }

    /// Name the tab, or with an empty name go back to the terminal's title.
    fn rename(&self, name: &str) {
        let name = name.trim();
        if name.is_empty() {
            *self.custom_title.borrow_mut() = None;
            let terminal = self
                .panes
                .iter()
                .find(|p| p.id == self.focused.get())
                .map(|p| terminal_tab::title_from_terminal(&p.terminal))
                .unwrap_or_else(terminal_tab::default_title);
            self.label.set_text(&terminal);
        } else {
            *self.custom_title.borrow_mut() = Some(name.to_string());
            self.label.set_text(name);
        }
        self.pill
            .set_tooltip_text(self.custom_title.borrow().as_deref());
    }
}

/// A bell this soon after the tab's last notification sends no new one, so a
/// program ringing repeatedly, or at the end of a long command, notifies once.
const BELL_NOTIFY_GAP: Duration = Duration::from_secs(3);

fn bell_may_notify(since_last: Option<Duration>) -> bool {
    since_last.is_none_or(|elapsed| elapsed >= BELL_NOTIFY_GAP)
}

struct AppState {
    window: ApplicationWindow,
    tab_strip: GtkBox,
    stack: Stack,
    tabs: RefCell<Vec<Tab>>,
    next_id: Cell<u32>,
    active: Cell<usize>,
    settings: RefCell<AppSettings>,
    chrome: ChromeBackground,
    style_provider: CssProvider,
    ask_panel: RefCell<Option<Rc<AskPanel>>>,
    saved_panel: Rc<SavedPanel>,
    /// Shown in the title bar while the active tab broadcasts; click to stop.
    broadcast_btn: gtk4::Button,
    /// Shown in the title bar while the active tab has a maximized pane.
    maximized_btn: gtk4::Button,
    /// Newest last.
    closed_tabs: RefCell<Vec<ClosedTab>>,
    /// The menu's Open Profile entry, filled from settings.
    profiles_menu: gio::Menu,
    /// The window already waited for full-screen programs' panes on closing.
    left_alt_screens: Cell<bool>,
    search_bar: RefCell<Option<Rc<SearchBar>>>,
    palette: RefCell<Option<Rc<palette::Palette>>>,
    find_all: RefCell<Option<Rc<find_all::FindAll>>>,
    /// Current keyboard shortcuts, matched before VTE sees a key press.
    bindings: RefCell<shortcuts::Bindings>,
    /// Held while this window is open, so other launches know it is running.
    _instance_lock: Option<session::InstanceLock>,
    /// Desktop notification id per tab name, to update or close it.
    notification_ids: RefCell<HashMap<String, u32>>,
    /// Consumed by the first tab only (`--command` / `-e`).
    pending_command: RefCell<Option<String>>,
    /// Absolute cwd for the first pane (`--working-directory` / `--dir`).
    pending_cwd: RefCell<Option<String>>,
}

enum PaneDir {
    Left,
    Right,
    Up,
    Down,
}

pub fn build_ui(app: &Application) {
    crate::crash::maybe_crash_for_test();
    let launch_opts = launch::take();
    if let Some(dir) = launch_opts.working_directory.as_deref() {
        apply_working_directory(dir);
    }

    let window = ApplicationWindow::builder()
        .application(app)
        .title("El-Terminal")
        .default_width(960)
        .default_height(640)
        .decorated(false)
        .build();
    window.add_css_class("terminal-window");
    window.set_resizable(true);
    window.set_icon_name(Some("el-terminal"));

    // Transparent outer surface; rounded frosted chrome is painted underneath.
    let overlay = Overlay::new();
    overlay.set_hexpand(true);
    overlay.set_vexpand(true);

    let chrome_bg = chrome::build_chrome_background();
    overlay.set_child(Some(chrome_bg.widget()));

    let root = GtkBox::new(Orientation::Vertical, 0);
    root.add_css_class("window-chrome");
    root.set_hexpand(true);
    root.set_vexpand(true);

    let top_bar = GtkBox::new(Orientation::Horizontal, 6);
    top_bar.add_css_class("top-bar");
    top_bar.set_hexpand(true);

    let tab_strip = GtkBox::new(Orientation::Horizontal, 4);
    tab_strip.add_css_class("tab-strip");
    tab_strip.set_halign(gtk4::Align::Start);
    tab_strip.set_visible(false);

    let new_tab_btn = tab_bar::build_new_tab_button();
    let ask_btn = ask::build_ask_button();
    let broadcast_btn = gtk4::Button::with_label("Broadcasting");
    broadcast_btn.add_css_class("broadcast-btn");
    broadcast_btn.set_tooltip_text(Some(
        "Typing goes to every pane in this tab. Click or press Ctrl+Shift+B to stop.",
    ));
    broadcast_btn.set_focus_on_click(false);
    broadcast_btn.set_visible(false);
    broadcast_btn.set_action_name(Some("win.broadcast"));
    let maximized_btn = gtk4::Button::with_label("Pane maximized");
    maximized_btn.add_css_class("maximized-btn");
    maximized_btn.set_tooltip_text(Some(
        "The tab's other panes are hidden. Click to show them again.",
    ));
    maximized_btn.set_focus_on_click(false);
    maximized_btn.set_visible(false);
    maximized_btn.set_action_name(Some("win.maximize-pane"));
    let menu_btn = tab_bar::build_menu_button();
    let status_dot = tab_bar::build_status_dot();
    let (window_controls, minimize_btn, maximize_btn, close_win_btn) =
        tab_bar::build_window_controls();

    let chrome_actions = GtkBox::new(Orientation::Horizontal, 6);
    chrome_actions.set_valign(gtk4::Align::Center);
    chrome_actions.append(&maximized_btn);
    chrome_actions.append(&broadcast_btn);
    chrome_actions.append(&new_tab_btn);
    chrome_actions.append(&crate::saved_panel::build_button());
    chrome_actions.append(&ask_btn);
    chrome_actions.append(&menu_btn);
    chrome_actions.append(&status_dot);
    chrome_actions.append(&window_controls);

    // GTK4 Box packs start→end; Align::End does not push widgets right.
    // An expanding spacer keeps chrome actions on the right when the tab strip is hidden.
    let spacer = GtkBox::new(Orientation::Horizontal, 0);
    spacer.set_hexpand(true);

    top_bar.append(&tab_strip);
    top_bar.append(&spacer);
    top_bar.append(&chrome_actions);

    let host = GtkBox::new(Orientation::Vertical, 0);
    host.add_css_class("terminal-host");
    host.set_hexpand(true);
    host.set_vexpand(true);

    let stack = Stack::new();
    stack.set_transition_type(StackTransitionType::None);
    stack.set_hexpand(true);
    stack.set_vexpand(true);
    // The search bar floats over the terminals so opening it never resizes them.
    let terminal_overlay = Overlay::new();
    terminal_overlay.set_child(Some(&stack));
    host.append(&terminal_overlay);

    // Content row: terminal host + Ask side panel
    let content_row = GtkBox::new(Orientation::Horizontal, 0);
    content_row.set_hexpand(true);
    content_row.set_vexpand(true);
    content_row.append(&host);

    let ask_panel = AskPanel::build();
    content_row.append(ask_panel.widget());
    let saved_panel = SavedPanel::build();
    content_row.append(saved_panel.widget());
    // One side panel at a time, so the terminal keeps its room.
    ask_panel.widget().connect_visible_notify(clone!(
        #[weak]
        saved_panel,
        move |ask| {
            if ask.get_visible() {
                saved_panel.set_visible(false);
            }
        }
    ));
    saved_panel.widget().connect_visible_notify(clone!(
        #[weak]
        ask_panel,
        move |saved| {
            if saved.get_visible() {
                ask_panel.set_visible(false);
            }
        }
    ));

    root.append(&top_bar);
    root.append(&content_row);
    overlay.add_overlay(&root);

    window.set_child(Some(&overlay));

    // Ensure the surface stays clear once mapped (needed for rounded corners).
    window.connect_realize(|window| {
        if let Some(surface) = window.surface() {
            // No opaque region — let compositor see alpha outside the rounded clip.
            surface.set_opaque_region(None);
        }
    });

    // Ask the compositor for backdrop blur when the protocol is available.
    crate::blur::install(&window);

    let settings = AppSettings::load();
    let (instance_lock, only_window) = session::acquire_instance_lock();

    let style_provider = CssProvider::new();
    gtk4::style_context_add_provider_for_display(
        &gdk::Display::default().expect("display"),
        &style_provider,
        STYLE_PROVIDER_PRIORITY_APPLICATION + 1,
    );

    let state = Rc::new(AppState {
        window: window.clone(),
        tab_strip,
        stack,
        tabs: RefCell::new(Vec::new()),
        next_id: Cell::new(0),
        active: Cell::new(0),
        settings: RefCell::new(settings),
        chrome: chrome_bg,
        style_provider,
        ask_panel: RefCell::new(Some(ask_panel.clone())),
        saved_panel,
        broadcast_btn: broadcast_btn.clone(),
        maximized_btn,
        closed_tabs: RefCell::new(Vec::new()),
        profiles_menu: gio::Menu::new(),
        left_alt_screens: Cell::new(false),
        search_bar: RefCell::new(None),
        palette: RefCell::new(None),
        find_all: RefCell::new(None),
        bindings: RefCell::new(shortcuts::Bindings::default()),
        _instance_lock: instance_lock,
        notification_ids: RefCell::new(HashMap::new()),
        pending_command: RefCell::new(launch_opts.command),
        pending_cwd: RefCell::new(launch_opts.working_directory),
    });
    follow_system_theme(&state);
    apply_theme_style(&state);
    terminal_tab::set_clipboard_policy(state.settings.borrow().clipboard_write);
    prompt_marks::set_separators(state.settings.borrow().prompt_separators);
    paste::set_confirm(state.settings.borrow().confirm_paste);
    prompt_marks::set_results(state.settings.borrow().command_results);
    {
        let weak = Rc::downgrade(&state);
        paste::set_pane_counter(move |terminal| {
            weak.upgrade()
                .map_or(1, |state| broadcast_targets(&state, terminal).len() + 1)
        });
    }

    let search_bar = {
        let weak = Rc::downgrade(&state);
        SearchBar::build(move || weak.upgrade().and_then(|s| active_terminal(&s)))
    };
    terminal_overlay.add_overlay(search_bar.widget());
    *state.search_bar.borrow_mut() = Some(search_bar);

    let find_everywhere = {
        let weak = Rc::downgrade(&state);
        find_all::FindAll::build(&state.window, move |terminal, jump| {
            if let Some(state) = weak.upgrade() {
                show_search_match(&state, terminal, jump);
            }
        })
    };
    terminal_overlay.add_overlay(find_everywhere.widget());
    *state.find_all.borrow_mut() = Some(find_everywhere);

    let command_palette = palette::Palette::build(&state.window);
    terminal_overlay.add_overlay(command_palette.widget());
    *state.palette.borrow_mut() = Some(command_palette);

    AskPanel::connect_ask(
        &ask_panel,
        clone!(
            #[strong]
            state,
            move || state.settings.borrow().clone()
        ),
        clone!(
            #[strong]
            state,
            move || active_terminal(&state)
        ),
        clone!(
            #[strong]
            state,
            move || open_settings(&state)
        ),
    );

    ask_panel.explain_button().connect_clicked(clone!(
        #[strong]
        state,
        move |_| explain(&state, Which::Last)
    ));

    install_drag(&top_bar, &state.window);
    install_resize(&overlay, &state.window);
    install_menu(&menu_btn, &state);
    install_window_controls(&state.window, &minimize_btn, &maximize_btn, &close_win_btn);
    install_actions(&state);
    install_shortcuts(&state);
    install_tab_drag(&state);
    show_profiles(&state);
    {
        let weak = Rc::downgrade(&state);
        state.saved_panel.connect_request(move |request| {
            if let Some(state) = weak.upgrade() {
                on_saved_request(&state, request);
            }
        });
    }
    listen_for_notification_clicks(&state);

    {
        let s = state.clone();
        new_tab_btn.connect_clicked(move |_| add_tab(&s));
    }
    {
        let s = state.clone();
        ask_btn.connect_clicked(move |_| toggle_ask(&s));
    }

    {
        let weak = Rc::downgrade(&state);
        terminal_tab::set_command_finished_handler(move |terminal, done| {
            if let Some(state) = weak.upgrade() {
                on_command_finished(&state, terminal, done);
            }
        });
    }
    {
        // Coming back to the window: the active tab's news has been seen.
        let weak = Rc::downgrade(&state);
        state.window.connect_is_active_notify(move |window| {
            if !window.is_active() {
                return;
            }
            if let Some(state) = weak.upgrade() {
                let name = state
                    .tabs
                    .borrow()
                    .get(state.active.get())
                    .map(|t| t.name.clone());
                if let Some(name) = name {
                    clear_attention(&state, &name);
                }
            }
        });
    }
    {
        let weak = Rc::downgrade(&state);
        state.window.connect_close_request(move |_| {
            if let Some(state) = weak.upgrade() {
                if leave_alt_screens(&state) {
                    // Closes again once the terminals have caught up.
                    return glib::Propagation::Stop;
                }
                save_session(&state, true);
            }
            glib::Propagation::Proceed
        });
    }

    // Restore only in the first window, and not when the launch asked for a
    // specific command or folder.
    let launch_profile = launch_opts.profile.clone();
    let explicit_launch = launch_profile.is_some()
        || state.pending_command.borrow().is_some()
        || state.pending_cwd.borrow().is_some();
    let saved = (state.settings.borrow().restore_session && only_window && !explicit_launch)
        .then(session::load)
        .flatten();
    let restored = saved.is_some_and(|saved| restore_session(&state, &saved));
    if let Some(name) = launch_profile {
        // A profile replaces the first tab, not --command / --dir.
        state.pending_command.borrow_mut().take();
        state.pending_cwd.borrow_mut().take();
        let found = profiles::find(&state.settings.borrow().profiles, &name);
        match found {
            Some(index) => open_profile(&state, index),
            None => {
                add_tab(&state);
                let name: String = name.chars().filter(|c| !c.is_control()).collect();
                eprintln!("el-terminal: no profile named {name:?}");
                if let Some(terminal) = active_terminal(&state) {
                    terminal.feed(format!("\x1b[33mNo profile named “{name}”. See Settings → Profiles.\x1b[0m\r\n").as_bytes());
                }
            }
        }
    } else if !restored {
        add_tab(&state);
    }
    if only_window {
        let report = crate::crash::crash_dir().and_then(|dir| crate::crash::take_new(&dir));
        if let (Some(report), Some(terminal)) = (report, active_terminal(&state)) {
            terminal.feed(
                format!(
                    "\x1b[33mEl-Terminal crashed last time. The report is in {}.\r\n\
                     Menu → Report a Bug… opens it as a GitHub issue for you to check and send.\x1b[0m\r\n",
                    crate::crash::redact(&report.display().to_string())
                )
                .as_bytes(),
            );
        }
    }
    if only_window && !explicit_launch && state.settings.borrow().show_shortcuts {
        // Still in the same main loop turn as the spawn, so this is on screen
        // before anything the shell prints, and under restored output.
        if let Some(terminal) = active_terminal(&state) {
            let split = state
                .tabs
                .borrow()
                .get(state.active.get())
                .is_some_and(|tab| tab.panes.len() > 1);
            let width = if split {
                welcome::SPLIT_WIDTH
            } else {
                welcome::DEFAULT_WIDTH
            };
            let list = welcome::text(&state.settings.borrow().shortcuts, width);
            terminal_tab::show_shortcut_list(&terminal, list);
        }
    }
    state.window.present();
}

/// A command ended in some pane. Tell the user if they weren't watching.
fn on_command_finished(state: &Rc<AppState>, terminal: &Terminal, done: &FinishedCommand) {
    let (enabled, min_secs) = {
        let settings = state.settings.borrow();
        (
            settings.notify_finished_commands,
            settings.notify_after_secs,
        )
    };
    if !enabled || done.duration < Duration::from_secs(u64::from(min_secs)) {
        return;
    }
    raise_attention(
        state,
        terminal,
        |_| true,
        |tab_title| notify::finished_text(&done.name, done.duration, tab_title),
    );
}

/// A program rang the terminal bell.
fn on_bell(state: &Rc<AppState>, terminal: &Terminal) {
    if !state.settings.borrow().notify_bell {
        return;
    }
    raise_attention(state, terminal, bell_may_notify, notify::bell_text);
}

/// Something happened in `terminal`: mark its tab if it is in the background,
/// and notify the desktop if the whole window is. Does nothing when the pane is
/// on screen. `may_notify` gets the time since the tab's last notification;
/// `text` makes the summary and body from the tab title.
fn raise_attention(
    state: &Rc<AppState>,
    terminal: &Terminal,
    may_notify: impl Fn(Option<Duration>) -> bool,
    text: impl Fn(&str) -> (String, String),
) {
    let window_active = state.window.is_active();
    let (tab_name, tab_title) = {
        let tabs = state.tabs.borrow();
        let Some((index, tab)) = tabs
            .iter()
            .enumerate()
            .find(|(_, t)| t.panes.iter().any(|p| p.terminal == *terminal))
        else {
            return;
        };
        let active_tab = index == state.active.get();
        // Another pane of the tab may be maximized over this one.
        let covered = tab.maximized.borrow().is_some() && hidden_in(terminal, &tab.root);
        if window_active && active_tab && !covered {
            // It happened on screen.
            return;
        }
        if covered && active_tab {
            state.maximized_btn.add_css_class("attention");
        }
        if !active_tab {
            tab.pill.add_css_class("attention");
        }
        // The tab marker is enough while the window has focus.
        if window_active || !may_notify(tab.last_notified.get().map(|t| t.elapsed())) {
            return;
        }
        tab.last_notified.set(Some(Instant::now()));
        (tab.name.clone(), tab.label.text().to_string())
    };
    let (summary, body) = text(&tab_title);
    let replaces = state
        .notification_ids
        .borrow()
        .get(&tab_name)
        .copied()
        .unwrap_or(0);
    let weak = Rc::downgrade(state);
    notify::send(&summary, &body, replaces, move |id| {
        if let Some(state) = weak.upgrade() {
            state.notification_ids.borrow_mut().insert(tab_name, id);
        }
    });
}

/// Clicking one of this window's notifications shows its tab.
fn listen_for_notification_clicks(state: &Rc<AppState>) {
    let weak = Rc::downgrade(state);
    notify::listen(move |id, token| {
        let Some(state) = weak.upgrade() else {
            return;
        };
        // Every window hears every click; only the one that sent it acts.
        let tab_name = state
            .notification_ids
            .borrow()
            .iter()
            .find(|(_, sent)| **sent == id)
            .map(|(name, _)| name.clone());
        let Some(tab_name) = tab_name else {
            return;
        };
        state.notification_ids.borrow_mut().remove(&tab_name);
        select_tab_by_name(&state, &tab_name);
        if let Some(token) = token {
            // Lets the compositor give focus to the window (xdg-activation).
            state.window.set_startup_id(&token);
        }
        state.window.present();
    });
}

/// The user is looking at `tab_name`: drop its marker and notification.
fn clear_attention(state: &AppState, tab_name: &str) {
    if let Some(tab) = state.tabs.borrow().iter().find(|t| t.name == tab_name) {
        tab.pill.remove_css_class("attention");
    }
    if let Some(id) = state.notification_ids.borrow_mut().remove(tab_name) {
        notify::close(id);
    }
}

/// Rebuild the saved tabs. False when nothing could be restored.
fn restore_session(state: &Rc<AppState>, saved: &Session) -> bool {
    for layout in &saved.tabs {
        add_tab_with(state, Some(layout));
    }
    let ask = session::load_ask();
    // The panes have their output now; don't keep it on disk while running.
    session::clear_outputs();
    if !ask.is_empty() && state.settings.borrow().restore_output {
        if let Some(panel) = state.ask_panel.borrow().as_ref() {
            let weak = Rc::downgrade(state);
            panel.restore(ask, move || {
                weak.upgrade().and_then(|state| active_terminal(&state))
            });
        }
    }
    let name = state
        .tabs
        .borrow()
        .get(saved.active_tab)
        .map(|t| t.name.clone());
    match name {
        Some(name) => {
            select_tab_by_name(state, &name);
            true
        }
        None => false,
    }
}

/// Remember this window's tabs for the next start (or forget them when
/// restore is turned off). `closing` also keeps what each pane shows and the
/// Ask conversation (when Restore terminal output is on), in private files
/// apart from the layout; saves while the window stays open (a rename)
/// leave that for the close.
fn save_session(state: &AppState, closing: bool) {
    let (restore, keep_output) = {
        let settings = state.settings.borrow();
        (settings.restore_session, settings.restore_output)
    };
    if !restore {
        session::clear();
        session::clear_outputs();
        return;
    }
    let mut outputs = (closing && keep_output).then(Vec::new);
    let tabs: Vec<TabLayout> = state
        .tabs
        .borrow()
        .iter()
        .map(|tab| tab_layout(tab, &mut outputs))
        .collect();
    if tabs.is_empty() {
        return;
    }
    let saved = Session::new(state.active.get(), tabs);
    if closing {
        let written = match &outputs {
            Some(outputs) => {
                let ask = state
                    .ask_panel
                    .borrow()
                    .as_ref()
                    .map(|panel| panel.history())
                    .unwrap_or_default();
                session::save_outputs(outputs, &ask)
            }
            None => {
                session::clear_outputs();
                Ok(())
            }
        };
        if let Err(err) = written {
            eprintln!("failed to save terminal output: {err}");
        }
    }
    if let Err(err) = session::save(&saved) {
        eprintln!("failed to save session: {err}");
    }
}

/// Describe a tab. `outputs`, when given, collects what its panes show.
fn tab_layout(tab: &Tab, outputs: &mut Option<Vec<(String, String)>>) -> TabLayout {
    let mut terminals = Vec::new();
    let maximized = tab.maximized.borrow();
    let ratios = maximized.as_ref().map_or(&[][..], |m| &m.ratios);
    let root = layout_from_widget(&tab.root, ratios, &mut terminals, outputs);
    let focused = tab.focused.get();
    let focused_pane = tab
        .panes
        .iter()
        .find(|p| p.id == focused)
        .and_then(|p| terminals.iter().position(|t| *t == p.terminal))
        .unwrap_or(0);
    TabLayout {
        focused_pane,
        root,
        title: tab.custom_title.borrow().clone(),
    }
}

/// Before saving what the panes show: a pane with vim or less open shows that
/// program's screen, not its own output. Put the normal screens back and close
/// again shortly, since terminals handle this in the background. False when
/// there is nothing to wait for.
fn leave_alt_screens(state: &Rc<AppState>) -> bool {
    let keeps_output = {
        let settings = state.settings.borrow();
        settings.restore_session && settings.restore_output
    };
    if !keeps_output || state.left_alt_screens.replace(true) {
        return false;
    }
    let mut waiting = false;
    for pane in state.tabs.borrow().iter().flat_map(|tab| &tab.panes) {
        if terminal_tab::on_alt_screen(&pane.terminal) {
            terminal_tab::leave_alt_screen(&pane.terminal);
            waiting = true;
        }
    }
    if waiting {
        let window = state.window.clone();
        glib::timeout_add_local_once(Duration::from_millis(80), move || window.close());
    }
    waiting
}

fn paned_size(paned: &Paned) -> i32 {
    match paned.orientation() {
        Orientation::Vertical => paned.height(),
        _ => paned.width(),
    }
}

/// A split's divider position as a fraction of its size.
fn paned_ratio(paned: &Paned) -> f64 {
    if let Some(ratio) = pending_ratio(paned) {
        return ratio;
    }
    let size = paned_size(paned);
    if size > 0 {
        f64::from(paned.position()) / f64::from(size)
    } else {
        0.5
    }
}

/// Describe a tab's widget tree. `ratios` overrides divider positions while a
/// pane is maximized. `terminals` collects panes in layout order;
/// `outputs`, when given, collects each pane's text under a file name.
fn layout_from_widget(
    widget: &Widget,
    ratios: &[(Paned, f64)],
    terminals: &mut Vec<Terminal>,
    outputs: &mut Option<Vec<(String, String)>>,
) -> Node {
    if let Some(terminal) = widget.downcast_ref::<Terminal>() {
        terminals.push(terminal.clone());
        let output = outputs.as_mut().and_then(|outputs| {
            let text = terminal_tab::output_text(terminal)?;
            let name = format!("pane-{}.txt", outputs.len());
            outputs.push((name.clone(), text));
            Some(name)
        });
        return Node::Pane {
            cwd: terminal_tab::shell_cwd(terminal),
            output,
        };
    }
    // A pane is an overlay holding the terminal and its scrollbar.
    if let Some(pane) = widget.downcast_ref::<gtk4::Overlay>() {
        if let Some(child) = pane.child() {
            return layout_from_widget(&child, ratios, terminals, outputs);
        }
    }
    if let Some(paned) = widget.downcast_ref::<Paned>() {
        let (start, end) = (paned.start_child(), paned.end_child());
        return match (start, end) {
            (Some(start), Some(end)) => {
                let direction = match paned.orientation() {
                    Orientation::Vertical => SplitDirection::Vertical,
                    _ => SplitDirection::Horizontal,
                };
                let ratio = ratios
                    .iter()
                    .find(|(p, _)| p == paned)
                    .map_or_else(|| paned_ratio(paned), |(_, ratio)| *ratio);
                Node::Split {
                    direction,
                    ratio,
                    start: Box::new(layout_from_widget(&start, ratios, terminals, outputs)),
                    end: Box::new(layout_from_widget(&end, ratios, terminals, outputs)),
                }
            }
            (Some(only), None) | (None, Some(only)) => {
                layout_from_widget(&only, ratios, terminals, outputs)
            }
            (None, None) => Node::Pane {
                cwd: None,
                output: None,
            },
        };
    }
    Node::Pane {
        cwd: None,
        output: None,
    }
}

fn apply_working_directory(dir: &str) {
    let path = Path::new(dir);
    if let Err(err) = env::set_current_dir(path) {
        eprintln!("el-terminal: failed to set working directory to {dir}: {err}");
    }
}

const RESIZE_MARGIN: f64 = 8.0;

fn install_resize(overlay: &Overlay, window: &ApplicationWindow) {
    let motion = EventControllerMotion::new();
    motion.set_propagation_phase(PropagationPhase::Capture);
    motion.connect_motion(clone!(
        #[weak]
        overlay,
        #[weak]
        window,
        move |_, x, y| {
            let cursor = if window.is_maximized() {
                None
            } else {
                resize_edge_at(&overlay, x, y).map(resize_cursor_name)
            };
            overlay.set_cursor_from_name(cursor);
        }
    ));
    motion.connect_leave(clone!(
        #[weak]
        overlay,
        move |_| {
            overlay.set_cursor_from_name(None);
        }
    ));
    overlay.add_controller(motion);

    let gesture = GestureClick::new();
    gesture.set_button(1);
    gesture.set_propagation_phase(PropagationPhase::Capture);
    gesture.connect_pressed(clone!(
        #[weak]
        overlay,
        #[weak]
        window,
        move |gesture, n_press, x, y| {
            if n_press != 1 || window.is_maximized() {
                return;
            }
            let Some(edge) = resize_edge_at(&overlay, x, y) else {
                return;
            };
            let Some(event) = gesture.current_event() else {
                return;
            };
            let Some(device) = event.device() else {
                return;
            };
            let Some(native) = window.native() else {
                return;
            };
            let Some(surface) = native.surface() else {
                return;
            };
            let Ok(toplevel) = surface.downcast::<gdk::Toplevel>() else {
                return;
            };
            let (sx, sy) = overlay
                .compute_point(&window, &gtk4::graphene::Point::new(x as f32, y as f32))
                .map(|p| (f64::from(p.x()), f64::from(p.y())))
                .unwrap_or((x, y));
            toplevel.begin_resize(edge, Some(&device), 1, sx, sy, event.time());
            gesture.set_state(EventSequenceState::Claimed);
        }
    ));
    overlay.add_controller(gesture);
}

fn resize_edge_at(overlay: &Overlay, x: f64, y: f64) -> Option<gdk::SurfaceEdge> {
    if hit_interactive_child(overlay, x, y) {
        return None;
    }
    let width = f64::from(overlay.width());
    let height = f64::from(overlay.height());
    if width < RESIZE_MARGIN * 2.0 || height < RESIZE_MARGIN * 2.0 {
        return None;
    }
    let left = x <= RESIZE_MARGIN;
    let right = x >= width - RESIZE_MARGIN;
    let top = y <= RESIZE_MARGIN;
    let bottom = y >= height - RESIZE_MARGIN;
    match (top, bottom, left, right) {
        (true, false, true, false) => Some(gdk::SurfaceEdge::NorthWest),
        (true, false, false, true) => Some(gdk::SurfaceEdge::NorthEast),
        (false, true, true, false) => Some(gdk::SurfaceEdge::SouthWest),
        (false, true, false, true) => Some(gdk::SurfaceEdge::SouthEast),
        (true, false, false, false) => Some(gdk::SurfaceEdge::North),
        (false, true, false, false) => Some(gdk::SurfaceEdge::South),
        (false, false, true, false) => Some(gdk::SurfaceEdge::West),
        (false, false, false, true) => Some(gdk::SurfaceEdge::East),
        _ => None,
    }
}

fn resize_cursor_name(edge: gdk::SurfaceEdge) -> &'static str {
    match edge {
        gdk::SurfaceEdge::NorthWest => "nw-resize",
        gdk::SurfaceEdge::North => "n-resize",
        gdk::SurfaceEdge::NorthEast => "ne-resize",
        gdk::SurfaceEdge::West => "w-resize",
        gdk::SurfaceEdge::East => "e-resize",
        gdk::SurfaceEdge::SouthWest => "sw-resize",
        gdk::SurfaceEdge::South => "s-resize",
        gdk::SurfaceEdge::SouthEast => "se-resize",
        _ => "default",
    }
}

fn install_drag(top_bar: &GtkBox, window: &ApplicationWindow) {
    let gesture = GestureClick::new();
    gesture.set_button(1);
    gesture.connect_pressed(clone!(
        #[weak]
        window,
        move |gesture, n_press, x, y| {
            if n_press != 1 {
                return;
            }
            // Ignore presses that landed on interactive children (tabs/buttons).
            if let Some(widget) = gesture.widget() {
                if hit_interactive_child(&widget, x, y) {
                    return;
                }
            }
            let Some(event) = gesture.current_event() else {
                return;
            };
            let Some(device) = event.device() else {
                return;
            };
            let Some(native) = window.native() else {
                return;
            };
            let Some(surface) = native.surface() else {
                return;
            };
            let Ok(toplevel) = surface.downcast::<gdk::Toplevel>() else {
                return;
            };
            toplevel.begin_move(&device, 1, x, y, event.time());
        }
    ));
    top_bar.add_controller(gesture);
}

fn hit_interactive_child(top_bar: &impl IsA<gtk4::Widget>, x: f64, y: f64) -> bool {
    let Some(picked) = top_bar.pick(x, y, gtk4::PickFlags::DEFAULT) else {
        return false;
    };
    let top = top_bar.upcast_ref::<gtk4::Widget>();
    let mut current = Some(picked);
    while let Some(widget) = current {
        if widget == *top {
            break;
        }
        if widget.has_css_class("tab-pill")
            || widget.has_css_class("tab-close")
            || widget.has_css_class("new-tab-btn")
            || widget.has_css_class("menu-btn")
            || widget.has_css_class("ask-btn")
            || widget.has_css_class("status-dot")
            || widget.has_css_class("window-control")
            || widget.has_css_class("window-controls")
            || widget.is::<gtk4::Button>()
        {
            return true;
        }
        current = widget.parent();
    }
    false
}

fn install_window_controls(
    window: &ApplicationWindow,
    minimize_btn: &gtk4::Button,
    maximize_btn: &gtk4::Button,
    close_btn: &gtk4::Button,
) {
    minimize_btn.connect_clicked(clone!(
        #[weak]
        window,
        move |_| {
            window.minimize();
        }
    ));

    maximize_btn.connect_clicked(clone!(
        #[weak]
        window,
        #[weak]
        maximize_btn,
        move |_| {
            if window.is_maximized() {
                window.unmaximize();
                maximize_btn.set_icon_name("window-maximize-symbolic");
                maximize_btn.set_tooltip_text(Some("Maximize"));
            } else {
                window.maximize();
                maximize_btn.set_icon_name("window-restore-symbolic");
                maximize_btn.set_tooltip_text(Some("Restore"));
            }
        }
    ));

    // Keep maximize icon in sync if the window is toggled externally.
    window.connect_maximized_notify(clone!(
        #[weak]
        maximize_btn,
        move |window| {
            if window.is_maximized() {
                maximize_btn.set_icon_name("window-restore-symbolic");
                maximize_btn.set_tooltip_text(Some("Restore"));
            } else {
                maximize_btn.set_icon_name("window-maximize-symbolic");
                maximize_btn.set_tooltip_text(Some("Maximize"));
            }
        }
    ));

    close_btn.connect_clicked(clone!(
        #[weak]
        window,
        move |_| {
            window.close();
        }
    ));
}

fn install_menu(menu_btn: &gtk4::Button, state: &Rc<AppState>) {
    let menu = gio::Menu::new();
    menu.append(Some("New Tab"), Some("win.new-tab"));
    // Empty (and not shown) until there are profiles.
    menu.append_section(None, &state.profiles_menu);
    menu.append(Some("Reopen Closed Tab"), Some("win.reopen-tab"));
    menu.append(Some("Previous Tab"), Some("win.prev-tab"));
    menu.append(Some("Next Tab"), Some("win.next-tab"));
    menu.append(Some("Close Tab"), Some("win.close-tab"));
    menu.append(Some("Rename Tab…"), Some("win.rename-tab"));
    menu.append(Some("Broadcast Input to Panes"), Some("win.broadcast"));
    menu.append(Some("Split Right"), Some("win.split-right"));
    menu.append(Some("Split Down"), Some("win.split-down"));
    menu.append(Some("Maximize Pane (on/off)"), Some("win.maximize-pane"));
    menu.append(Some("Find…"), Some("win.find"));
    menu.append(Some("Find in All Tabs…"), Some("win.find-all"));
    menu.append(Some("Saved Commands"), Some("win.saved-commands"));
    menu.append(Some("Ask…"), Some("win.ask"));
    menu.append(Some("Explain Last Command"), Some("win.explain"));
    menu.append(Some("Command Palette…"), Some("win.palette"));
    menu.append(Some("Settings…"), Some("win.settings"));
    menu.append(Some("Report a Bug…"), Some("win.report-bug"));
    menu.append(Some("Quit"), Some("win.quit"));

    let popover = gtk4::PopoverMenu::from_model(Some(&menu));
    popover.set_parent(menu_btn);
    popover.set_has_arrow(false);
    popover.add_css_class("menu");

    // GTK leaves the focus on the title bar's buttons when the menu closes.
    // Give it back to the terminal, unless the chosen action took it.
    popover.connect_closed(clone!(
        #[strong]
        state,
        #[weak]
        menu_btn,
        move |_| {
            let state = state.clone();
            glib::idle_add_local_once(move || {
                let focus = GtkWindowExt::focus(&state.window);
                let in_title_bar = focus.is_none_or(|widget| {
                    menu_btn
                        .parent()
                        .is_some_and(|bar| widget.is_ancestor(&bar))
                });
                if in_title_bar {
                    if let Some(terminal) = active_terminal(&state) {
                        terminal.grab_focus();
                    }
                }
            });
        }
    ));

    menu_btn.connect_clicked(clone!(
        #[strong]
        popover,
        move |_| {
            popover.popup();
        }
    ));

    let quit = gio::SimpleAction::new("quit", None);
    let window = state.window.clone();
    quit.connect_activate(move |_, _| {
        window.close();
    });
    state.window.add_action(&quit);

    // Opens a pre-filled issue in the browser; the user reads and sends it.
    let report_bug = gio::SimpleAction::new("report-bug", None);
    let window = state.window.clone();
    report_bug.connect_activate(move |_, _| {
        crate::terminal_links::open_uri(&crate::crash::issue_link(), &window);
    });
    state.window.add_action(&report_bug);

    let settings_action = gio::SimpleAction::new("settings", None);
    settings_action.connect_activate(clone!(
        #[strong]
        state,
        move |_, _| open_settings(&state)
    ));
    state.window.add_action(&settings_action);

    let find_action = gio::SimpleAction::new("find", None);
    find_action.connect_activate(clone!(
        #[strong]
        state,
        move |_, _| open_search(&state)
    ));
    state.window.add_action(&find_action);

    let ask_action = gio::SimpleAction::new("ask", None);
    ask_action.connect_activate(clone!(
        #[strong]
        state,
        move |_, _| toggle_ask(&state)
    ));
    state.window.add_action(&ask_action);

    let rename_action = gio::SimpleAction::new("rename-tab", None);
    rename_action.connect_activate(clone!(
        #[strong]
        state,
        move |_, _| {
            let name = state
                .tabs
                .borrow()
                .get(state.active.get())
                .map(|t| t.name.clone());
            if let Some(name) = name {
                rename_tab(&state, &name);
            }
        }
    ));
    state.window.add_action(&rename_action);

    type Run = fn(&Rc<AppState>);
    let simple: [(&str, Run); 7] = [
        ("saved-commands", toggle_saved_panel),
        ("find-all", toggle_find_all),
        ("copy-mode", |state| {
            if let Some(terminal) = active_terminal(state) {
                copy_mode::toggle(&terminal);
            }
        }),
        ("reopen-tab", reopen_tab),
        ("move-tab-left", |state| move_active_tab(state, -1)),
        ("move-tab-right", |state| move_active_tab(state, 1)),
        ("maximize-pane", toggle_maximized),
    ];
    for (name, run) in simple {
        let action = gio::SimpleAction::new(name, None);
        action.connect_activate(clone!(
            #[strong]
            state,
            move |_, _| run(&state)
        ));
        state.window.add_action(&action);
    }

    let open_profile_action = gio::SimpleAction::new("open-profile", Some(glib::VariantTy::UINT32));
    open_profile_action.connect_activate(clone!(
        #[strong]
        state,
        move |_, index| {
            if let Some(index) = index.and_then(|v| v.get::<u32>()) {
                open_profile(&state, index as usize);
            }
        }
    ));
    state.window.add_action(&open_profile_action);

    let insert_command_action =
        gio::SimpleAction::new("insert-command", Some(glib::VariantTy::UINT32));
    insert_command_action.connect_activate(clone!(
        #[strong]
        state,
        move |_, index| {
            let Some(index) = index.and_then(|v| v.get::<u32>()) else {
                return;
            };
            let saved = state
                .settings
                .borrow()
                .saved_commands
                .get(index as usize)
                .cloned();
            if let (Some(saved), Some(terminal)) = (saved, active_terminal(&state)) {
                crate::snippets::insert(&terminal, &saved);
            }
        }
    ));
    state.window.add_action(&insert_command_action);

    let broadcast_action = gio::SimpleAction::new("broadcast", None);
    broadcast_action.connect_activate(clone!(
        #[strong]
        state,
        move |_, _| toggle_broadcast(&state)
    ));
    state.window.add_action(&broadcast_action);

    let explain_failure = gio::SimpleAction::new("explain-failure", None);
    explain_failure.connect_activate(clone!(
        #[strong]
        state,
        move |_, _| explain(&state, Which::Failed)
    ));
    state.window.add_action(&explain_failure);

    let previous_failure = gio::SimpleAction::new("previous-failure", None);
    previous_failure.connect_activate(clone!(
        #[strong]
        state,
        move |_, _| {
            if let Some(term) = active_terminal(&state) {
                if !prompt_marks::jump_to_failure(&term) {
                    term.error_bell();
                }
            }
        }
    ));
    state.window.add_action(&previous_failure);

    let explain_action = gio::SimpleAction::new("explain", None);
    explain_action.connect_activate(clone!(
        #[strong]
        state,
        move |_, _| explain(&state, Which::Last)
    ));
    state.window.add_action(&explain_action);

    let explain_here = gio::SimpleAction::new("explain-here", None);
    explain_here.connect_activate(clone!(
        #[strong]
        state,
        move |_, _| explain(&state, Which::Clicked)
    ));
    state.window.add_action(&explain_here);

    for (name, which) in [
        ("copy-output", Which::Last),
        ("copy-output-here", Which::Clicked),
    ] {
        let action = gio::SimpleAction::new(name, None);
        action.connect_activate(clone!(
            #[strong]
            state,
            move |_, _| copy_output(&state, which)
        ));
        state.window.add_action(&action);
    }

    for (name, clicked) in [("save-command", false), ("save-command-here", true)] {
        let action = gio::SimpleAction::new(name, None);
        action.connect_activate(clone!(
            #[strong]
            state,
            move |_, _| save_command(&state, clicked)
        ));
        state.window.add_action(&action);
    }

    let palette_action = gio::SimpleAction::new("palette", None);
    palette_action.connect_activate(clone!(
        #[strong]
        state,
        move |_, _| {
            if let Some(palette) = state.palette.borrow().as_ref() {
                palette.toggle();
            }
        }
    ));
    state.window.add_action(&palette_action);

    let quick_select_action = gio::SimpleAction::new("quick-select", None);
    quick_select_action.connect_activate(clone!(
        #[strong]
        state,
        move |_, _| {
            if let Some(term) = active_terminal(&state) {
                if !quick_select::toggle(&term) {
                    term.error_bell();
                }
            }
        }
    ));
    state.window.add_action(&quick_select_action);

    let focus_action = gio::SimpleAction::new("focus-active", None);
    focus_action.connect_activate(clone!(
        #[strong]
        state,
        move |_, _| {
            if let Some(term) = active_terminal(&state) {
                term.grab_focus();
            }
        }
    ));
    state.window.add_action(&focus_action);
}

/// Ask to explain the selected text, or else the last command and its output.
/// Which command an action on a command's section applies to.
#[derive(Clone, Copy)]
enum Which {
    /// The newest one.
    Last,
    /// The one last right-clicked.
    Clicked,
    /// The newest one that failed.
    Failed,
}

fn command_text(term: &Terminal, which: Which, max_chars: usize) -> Option<(String, String)> {
    match which {
        Which::Last => prompt_marks::last_command(term, max_chars),
        Which::Clicked => prompt_marks::clicked_command(term, max_chars),
        Which::Failed => prompt_marks::failed_command(term, max_chars),
    }
}

/// Copy a command's output (without the command line) to the clipboard.
fn copy_output(state: &AppState, which: Which) {
    let Some(term) = active_terminal(state) else {
        return;
    };
    match command_text(&term, which, usize::MAX) {
        Some((_, output)) if !output.is_empty() => terminal_tab::copy_to_clipboard(&term, &output),
        _ => term.error_bell(),
    }
}

/// Save the selected line, or else a command from this pane, under a name.
fn save_command(state: &Rc<AppState>, clicked: bool) {
    let Some(term) = active_terminal(state) else {
        return;
    };
    let selected = term
        .has_selection()
        .then(|| term.text_selected(vte4::Format::Text))
        .flatten()
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty() && !text.contains('\n'));
    let Some(command) = selected.or_else(|| prompt_marks::typed_command(&term, clicked)) else {
        term.error_bell();
        return;
    };
    let known = state
        .settings
        .borrow()
        .saved_commands
        .iter()
        .find(|saved| saved.command == command && saved.name != command)
        .map(|saved| saved.name.clone())
        .unwrap_or_default();
    crate::snippets::ask_to_save(
        &term,
        "Save Command",
        &command,
        &known,
        clone!(
            #[strong]
            state,
            move |saved| {
                change_saved_commands(&state, |list| crate::snippets::add(list, saved));
            }
        ),
    );
}

/// Change the saved commands on disk and show the new list; `None` if they
/// couldn't be saved.
fn change_saved_commands<T>(
    state: &AppState,
    change: impl FnOnce(&mut Vec<crate::snippets::SavedCommand>) -> T,
) -> Option<T> {
    let result = state.settings.borrow_mut().change_saved_commands(change);
    show_profiles(state);
    match result {
        Ok(value) => {
            state.saved_panel.notify("");
            Some(value)
        }
        Err(err) => {
            eprintln!("failed to save settings: {err}");
            state.saved_panel.notify(&format!("Couldn't save: {err}"));
            if let Some(term) = active_terminal(state) {
                term.error_bell();
            }
            None
        }
    }
}

fn toggle_saved_panel(state: &Rc<AppState>) {
    let show = !state.saved_panel.is_visible();
    if show {
        // Another window may have changed them.
        state.settings.borrow_mut().reload_saved_commands();
        show_profiles(state);
    }
    state.saved_panel.set_visible(show);
    if !show {
        if let Some(term) = active_terminal(state) {
            term.grab_focus();
        }
    }
}

/// A button in the Saved Commands panel was pressed.
fn on_saved_request(state: &Rc<AppState>, request: Request) {
    let Some(term) = active_terminal(state) else {
        return;
    };
    match request {
        Request::Close => toggle_saved_panel(state),
        Request::Run(saved) => crate::snippets::run(&term, &saved),
        Request::Insert(saved) => crate::snippets::insert(&term, &saved),
        Request::Add => crate::snippets::ask_to_save(
            &term,
            "Add Command",
            "",
            "",
            clone!(
                #[strong]
                state,
                move |saved| {
                    change_saved_commands(&state, |list| crate::snippets::add(list, saved));
                }
            ),
        ),
        Request::Edit(old) => crate::snippets::ask_to_save(
            &term,
            "Edit Command",
            &old.command.clone(),
            &old.name.clone(),
            clone!(
                #[strong]
                state,
                move |new| {
                    change_saved_commands(&state, |list| crate::snippets::replace(list, &old, new));
                }
            ),
        ),
        Request::Delete(saved) => {
            let index = change_saved_commands(state, |list| crate::snippets::remove(list, &saved))
                .flatten();
            if let Some(index) = index {
                state.saved_panel.offer_undo(index, saved);
            }
            term.grab_focus();
        }
        Request::Restore(index, saved) => {
            change_saved_commands(state, |list| list.insert(index.min(list.len()), saved));
            term.grab_focus();
        }
    }
}

fn explain(state: &Rc<AppState>, which: Which) {
    let Some(panel) = state.ask_panel.borrow().clone() else {
        return;
    };
    let Some(term) = active_terminal(state) else {
        return;
    };
    let selected = (term.has_selection() && !matches!(which, Which::Failed))
        .then(|| term.text_selected(vte4::Format::Text))
        .flatten()
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty());
    let prompt = match selected {
        Some(text) => ask::explain_prompt(None, &text),
        None => match command_text(&term, which, prompt_marks::EXPLAIN_MAX_CHARS) {
            Some((command, output)) => ask::explain_prompt(Some(&command), &output),
            None => {
                panel.notify(match which {
                    Which::Failed => "No failed command in this pane.",
                    _ => "No command to explain yet: run one, or select some text first.",
                });
                return;
            }
        },
    };
    let settings = state.settings.borrow().clone();
    AskPanel::run_prompt(
        &panel,
        &prompt,
        true,
        &settings,
        clone!(
            #[strong]
            state,
            move || active_terminal(&state)
        ),
        clone!(
            #[strong]
            state,
            move || open_settings(&state)
        ),
    );
}

fn install_actions(state: &Rc<AppState>) {
    context_menu::install_window_actions(
        &state.window,
        clone!(
            #[strong]
            state,
            move || {
                if let Some(term) = active_terminal(&state) {
                    terminal_tab::copy_selection(&term);
                }
            }
        ),
        clone!(
            #[strong]
            state,
            move || {
                if let Some(term) = active_terminal(&state) {
                    paste::paste_clipboard(&term);
                }
            }
        ),
        clone!(
            #[strong]
            state,
            move || {
                if let Some(term) = active_terminal(&state) {
                    terminal_tab::select_all(&term);
                }
            }
        ),
        clone!(
            #[strong]
            state,
            move || add_tab(&state)
        ),
        clone!(
            #[strong]
            state,
            move || close_active_tab(&state)
        ),
        clone!(
            #[strong]
            state,
            move || split_active(&state, Orientation::Horizontal)
        ),
        clone!(
            #[strong]
            state,
            move || split_active(&state, Orientation::Vertical)
        ),
        clone!(
            #[strong]
            state,
            move || close_active_pane(&state)
        ),
    );

    context_menu::install_navigation_actions(
        &state.window,
        clone!(
            #[strong]
            state,
            move || cycle_tab(&state, -1)
        ),
        clone!(
            #[strong]
            state,
            move || cycle_tab(&state, 1)
        ),
        clone!(
            #[strong]
            state,
            move || focus_pane_in_direction(&state, PaneDir::Left)
        ),
        clone!(
            #[strong]
            state,
            move || focus_pane_in_direction(&state, PaneDir::Right)
        ),
        clone!(
            #[strong]
            state,
            move || focus_pane_in_direction(&state, PaneDir::Up)
        ),
        clone!(
            #[strong]
            state,
            move || focus_pane_in_direction(&state, PaneDir::Down)
        ),
    );
}

fn install_shortcuts(state: &Rc<AppState>) {
    apply_shortcuts(state);

    // VTE swallows most key presses before GTK's accelerators see them, so
    // match the configured shortcuts here first.
    let controller = EventControllerKey::new();
    controller.set_propagation_phase(gtk4::PropagationPhase::Capture);
    controller.connect_key_pressed(clone!(
        #[strong]
        state,
        move |_, key, code, mods| {
            let target = state.bindings.borrow().target(key, code, mods);
            match target {
                Some(shortcuts::Target::Action(action)) => {
                    WidgetExt::activate_action(&state.window, &format!("win.{action}"), None).ok();
                    return glib::Propagation::Stop;
                }
                Some(shortcuts::Target::Profile(index)) => {
                    open_profile(&state, index);
                    return glib::Propagation::Stop;
                }
                None => {}
            }

            let ctrl = mods.contains(ModifierType::CONTROL_MASK);
            let shift = mods.contains(ModifierType::SHIFT_MASK);
            let alt = mods.contains(ModifierType::ALT_MASK);

            // Zoom the focused pane: Ctrl+= / Ctrl++ in, Ctrl+- out, Ctrl+0 reset.
            if ctrl && !alt {
                let zoom = match key {
                    Key::equal | Key::plus | Key::KP_Add => Some(1),
                    Key::minus | Key::KP_Subtract if !shift => Some(-1),
                    Key::_0 | Key::KP_0 if !shift => Some(0),
                    _ => None,
                };
                if let Some(steps) = zoom {
                    if let Some(term) = active_terminal(&state) {
                        if steps == 0 {
                            terminal_tab::reset_zoom(&term);
                        } else {
                            terminal_tab::zoom(&term, steps);
                        }
                    }
                    return glib::Propagation::Stop;
                }
            }

            // Jump between prompts: Ctrl+Shift+Up / Down.
            if ctrl && shift && !alt {
                let direction = match key {
                    Key::Up | Key::KP_Up => Some(prompt_marks::Direction::Previous),
                    Key::Down | Key::KP_Down => Some(prompt_marks::Direction::Next),
                    _ => None,
                };
                if let Some(direction) = direction {
                    if let Some(term) = active_terminal(&state) {
                        prompt_marks::jump(&term, direction);
                    }
                    return glib::Propagation::Stop;
                }
            }
            glib::Propagation::Proceed
        }
    ));
    state.window.add_controller(controller);
}

/// Load the shortcuts from settings: the matcher above, plus application
/// accelerators so menus and the palette show the same keys.
fn apply_shortcuts(state: &AppState) {
    let (overrides, profiles) = {
        let settings = state.settings.borrow();
        let profiles: Vec<String> = settings
            .profiles
            .iter()
            .map(|p| p.shortcut.clone())
            .collect();
        (settings.shortcuts.clone(), profiles)
    };
    let display = gtk4::prelude::WidgetExt::display(&state.window);
    *state.bindings.borrow_mut() = shortcuts::Bindings::new(Some(&display), &overrides, &profiles);
    if let Some(app) = state.window.application() {
        shortcuts::apply_accels(&app, &overrides);
    }
}

fn open_settings(state: &Rc<AppState>) {
    // Saving the dialog writes the whole list.
    state.settings.borrow_mut().reload_saved_commands();
    show_profiles(state);
    let current = state.settings.borrow().clone();
    let opened_with = current.saved_commands.clone();
    settings_ui::open_settings_dialog(
        &state.window,
        &current,
        clone!(
            #[strong]
            state,
            move |mut preview| {
                // They may have changed in the panel since the dialog opened.
                preview.saved_commands = state.settings.borrow().saved_commands.clone();
                *state.settings.borrow_mut() = preview;
                apply_settings_to_all(&state);
            }
        ),
        clone!(
            #[strong]
            state,
            move |mut new_settings| {
                // Not edited in the dialog: keep changes made meanwhile.
                if new_settings.saved_commands == opened_with {
                    let mut settings = state.settings.borrow_mut();
                    settings.reload_saved_commands();
                    new_settings.saved_commands = settings.saved_commands.clone();
                }
                if let Err(err) = new_settings.save() {
                    eprintln!("failed to save settings: {err}");
                }
                *state.settings.borrow_mut() = new_settings;
                follow_system_theme(&state);
                apply_settings_to_all(&state);
            }
        ),
    );
}

/// Open Find in All Tabs over every pane's text.
fn toggle_find_all(state: &Rc<AppState>) {
    let panes: Vec<(String, Terminal)> = state
        .tabs
        .borrow()
        .iter()
        .flat_map(|tab| {
            let title = tab.label.text().to_string();
            tab.panes
                .iter()
                .map(move |p| (title.clone(), p.terminal.clone()))
        })
        .collect();
    if let Some(find) = state.find_all.borrow().as_ref() {
        find.toggle(panes);
    }
}

/// Show `terminal`'s pane with the search bar on a match of `query`.
fn show_search_match(state: &Rc<AppState>, terminal: &Terminal, jump: search_bar::Jump) {
    let tab = state
        .tabs
        .borrow()
        .iter()
        .find(|tab| tab.panes.iter().any(|p| p.terminal == *terminal))
        .map(|tab| (tab.name.clone(), hidden_in(terminal, &tab.root)));
    let Some((tab_name, hidden)) = tab else {
        return;
    };
    if hidden {
        unmaximize_by_name(state, &tab_name);
    }
    select_tab_by_name(state, &tab_name);
    focus_pane_terminal(state, terminal);
    terminal.grab_focus();
    if let Some(bar) = state.search_bar.borrow().clone() {
        bar.show_match(jump);
    }
}

fn open_search(state: &AppState) {
    if let Some(bar) = state.search_bar.borrow().as_ref() {
        bar.open();
    }
}

fn toggle_ask(state: &AppState) {
    if let Some(panel) = state.ask_panel.borrow().as_ref() {
        panel.toggle();
    }
}

fn apply_theme_style(state: &AppState) {
    let settings = state.settings.borrow();
    let style = settings.active_style();
    state.style_provider.load_from_string(&style.to_css());
    state
        .chrome
        .apply_style(style.window_radius, style.chrome_fill, style.window_border);
}

/// Start watching the desktop's light or dark mode, if the settings follow it.
fn follow_system_theme(state: &Rc<AppState>) {
    if !state.settings.borrow().follow_system {
        return;
    }
    let weak = Rc::downgrade(state);
    crate::system_theme::watch(move || {
        if let Some(state) = weak.upgrade() {
            if state.settings.borrow().follow_system {
                apply_settings_to_all(&state);
            }
        }
    });
}

fn apply_settings_to_all(state: &AppState) {
    apply_theme_style(state);
    apply_shortcuts(state);
    show_profiles(state);
    let settings = state.settings.borrow().clone();
    terminal_tab::set_clipboard_policy(settings.clipboard_write);
    prompt_marks::set_separators(settings.prompt_separators);
    paste::set_confirm(settings.confirm_paste);
    prompt_marks::set_results(settings.command_results);
    let tabs = state.tabs.borrow();
    for tab in tabs.iter() {
        for pane in &tab.panes {
            terminal_tab::apply_font(&pane.terminal, &settings);
            terminal_tab::apply_palette(&pane.terminal, settings.active_style());
            terminal_links::set_link_color(&pane.terminal, &settings.active_style().accent_blue);
            prompt_marks::refresh(&pane.terminal);
        }
    }
}

fn active_terminal(state: &AppState) -> Option<Terminal> {
    let tabs = state.tabs.borrow();
    let tab = tabs.get(state.active.get())?;
    let focused = tab.focused.get();
    tab.panes
        .iter()
        .find(|p| p.id == focused)
        .map(|p| p.terminal.clone())
}

fn next_id(state: &AppState) -> u32 {
    let id = state.next_id.get();
    state.next_id.set(id + 1);
    id
}

fn update_tabs_visibility(state: &AppState) {
    let show = state.tabs.borrow().len() > 1;
    state.tab_strip.set_visible(show);
}

fn add_tab(state: &Rc<AppState>) {
    add_tab_with(state, None);
}

/// List the launch profiles in the command palette and the menu, and the saved
/// commands in the palette and their panel.
fn show_profiles(state: &AppState) {
    let profiles: Vec<(String, String)> = {
        let settings = state.settings.borrow();
        settings
            .profiles
            .iter()
            .map(|p| (p.name.clone(), p.shortcut.clone()))
            .collect()
    };
    if let Some(palette) = state.palette.borrow().as_ref() {
        palette.set_profiles(&profiles);
        let names: Vec<String> = state
            .settings
            .borrow()
            .saved_commands
            .iter()
            .map(|saved| saved.name.clone())
            .collect();
        palette.set_saved_commands(&names);
    }
    let saved = state.settings.borrow().saved_commands.clone();
    state.saved_panel.show(&saved);
    state.profiles_menu.remove_all();
    if profiles.is_empty() {
        return;
    }
    let list = gio::Menu::new();
    for (index, (name, shortcut)) in profiles.iter().enumerate() {
        // An underscore would mark the next letter as a mnemonic.
        let item = gio::MenuItem::new(Some(&name.replace('_', "__")), None);
        item.set_action_and_target_value(
            Some("win.open-profile"),
            Some(&(index as u32).to_variant()),
        );
        if !shortcut.is_empty() {
            item.set_attribute_value("accel", Some(&shortcut.to_variant()));
        }
        list.append_item(&item);
    }
    state
        .profiles_menu
        .append_submenu(Some("Open Profile"), &list);
}

/// Open a launch profile: a tab with its name and panes, each in its folder
/// with its command typed at the prompt.
fn open_profile(state: &Rc<AppState>, index: usize) {
    let Some(profile) = state.settings.borrow().profiles.get(index).cloned() else {
        return;
    };
    let starts = profile.pane_starts();
    let cwds = starts
        .iter()
        .map(|start| {
            let dir = start.directory.as_ref().filter(|dir| dir.is_dir())?;
            dir.to_str().map(str::to_string)
        })
        .collect();
    let layout = TabLayout {
        focused_pane: 0,
        root: profile.layout(cwds),
        title: Some(profile.name.clone()),
    };
    add_tab_with(state, Some(&layout));
    // Panes are listed in layout order, like the profile's.
    let terminals: Vec<Terminal> = state
        .tabs
        .borrow()
        .get(state.active.get())
        .map(|tab| tab.panes.iter().map(|p| p.terminal.clone()).collect())
        .unwrap_or_default();
    for (terminal, start) in terminals.iter().zip(&starts) {
        match start.directory.as_ref().filter(|dir| !dir.is_dir()) {
            // Its command was meant for that folder: don't run it elsewhere.
            Some(dir) => {
                let dir: String = dir
                    .display()
                    .to_string()
                    .chars()
                    .filter(|c| !c.is_control())
                    .collect();
                let note = if start.command.is_empty() {
                    ""
                } else {
                    " Its command was not run."
                };
                terminal
                    .feed(format!("\x1b[33mFolder not found: {dir}.{note}\x1b[0m\r\n").as_bytes());
            }
            None => terminal_tab::run_at_prompt(terminal, &start.command),
        }
    }
}

/// Open the tab closed last, with its splits, folders and name.
fn reopen_tab(state: &Rc<AppState>) {
    let Some(mut closed) = state.closed_tabs.borrow_mut().pop() else {
        if let Some(terminal) = active_terminal(state) {
            terminal.error_bell();
        }
        return;
    };
    // Folders may have been deleted since.
    closed.layout.root.sanitize();
    add_tab_with(state, Some(&closed.layout));
    let last = state.tabs.borrow().len() - 1;
    move_tab(state, last, closed.index.min(last));
}

fn remember_closed(state: &AppState, index: usize, layout: TabLayout) {
    let mut closed = state.closed_tabs.borrow_mut();
    closed.push(ClosedTab { index, layout });
    if closed.len() > MAX_CLOSED_TABS {
        closed.remove(0);
    }
}

/// Move a tab to another place in the strip, keeping the same tab active.
fn move_tab(state: &AppState, from: usize, to: usize) {
    let mut tabs = state.tabs.borrow_mut();
    if from == to || from >= tabs.len() || to >= tabs.len() {
        return;
    }
    let tab = tabs.remove(from);
    tabs.insert(to, tab);
    let active = state.active.get();
    state.active.set(index_after_move(active, from, to));
    let before = to.checked_sub(1).map(|i| tabs[i].pill.clone());
    state
        .tab_strip
        .reorder_child_after(&tabs[to].pill, before.as_ref());
}

/// Where the item at `index` ends up when `from` is moved to `to`.
fn index_after_move(index: usize, from: usize, to: usize) -> usize {
    if index == from {
        to
    } else if from < index && index <= to {
        index - 1
    } else if to <= index && index < from {
        index + 1
    } else {
        index
    }
}

fn move_active_tab(state: &Rc<AppState>, delta: isize) {
    let from = state.active.get();
    // Stops at the ends.
    if let Some(to) = from.checked_add_signed(delta) {
        move_tab(state, from, to);
    }
}

/// Drag a tab along the strip to reorder it. The gesture is on the strip,
/// which stays put, not on the tab that moves.
fn install_tab_drag(state: &Rc<AppState>) {
    let dragged: Rc<RefCell<Option<GtkBox>>> = Rc::default();
    let drag = gtk4::GestureDrag::new();
    drag.set_button(1);
    drag.connect_drag_begin(clone!(
        #[strong]
        state,
        #[strong]
        dragged,
        move |_, x, y| {
            let strip = state.tab_strip.upcast_ref::<Widget>();
            let picked = strip.pick(x, y, gtk4::PickFlags::DEFAULT);
            let on_button = picked.as_ref().is_some_and(|w| {
                w.is::<gtk4::Button>() || w.ancestor(gtk4::Button::static_type()).is_some()
            });
            *dragged.borrow_mut() =
                state
                    .tabs
                    .borrow()
                    .iter()
                    .map(|tab| tab.pill.clone())
                    .find(|pill| {
                        !on_button
                            && picked.as_ref().is_some_and(|w| {
                                w == pill.upcast_ref::<Widget>() || w.is_ancestor(pill)
                            })
                    });
        }
    ));
    drag.connect_drag_update(clone!(
        #[strong]
        state,
        #[strong]
        dragged,
        move |drag, dx, _| {
            let dragged = dragged.borrow();
            let (Some(pill), Some((start, _))) = (dragged.as_ref(), drag.start_point()) else {
                return;
            };
            if !pill.has_css_class("dragging") {
                if dx.abs() < TAB_DRAG_THRESHOLD {
                    return;
                }
                pill.add_css_class("dragging");
            }
            let (from, middles) = {
                let tabs = state.tabs.borrow();
                let Some(from) = tabs.iter().position(|t| t.pill == *pill) else {
                    return;
                };
                let middles: Vec<f64> = tabs
                    .iter()
                    .filter_map(|t| t.pill.compute_bounds(&state.tab_strip))
                    .map(|b| f64::from(b.x() + b.width() / 2.0))
                    .collect();
                if middles.len() != tabs.len() {
                    return;
                }
                (from, middles)
            };
            move_tab(&state, from, drop_index(&middles, from, start + dx));
        }
    ));
    let finish = move || {
        if let Some(pill) = dragged.borrow_mut().take() {
            pill.remove_css_class("dragging");
        }
    };
    drag.connect_drag_end(clone!(
        #[strong]
        finish,
        move |_, _, _| finish()
    ));
    drag.connect_cancel(move |_, _| finish());
    state.tab_strip.add_controller(drag);
}

/// Where a tab dragged from `from` goes with the pointer at `x`: past every
/// neighbor whose middle (in `middles`) the pointer has crossed.
fn drop_index(middles: &[f64], from: usize, x: f64) -> usize {
    let mut to = from;
    while to + 1 < middles.len() && x > middles[to + 1] {
        to += 1;
    }
    while to > 0 && x < middles[to - 1] {
        to -= 1;
    }
    to
}

/// Let the focused pane fill its tab, or put the splits back.
fn toggle_maximized(state: &Rc<AppState>) {
    let tabs = state.tabs.borrow();
    let Some(tab) = tabs.get(state.active.get()) else {
        return;
    };
    if !unmaximize(tab) {
        maximize(tab, tab.focused.get());
    }
    show_maximized(state, Some(tab));
    let terminal = tab
        .panes
        .iter()
        .find(|p| p.id == tab.focused.get())
        .map(|p| p.terminal.clone());
    drop(tabs);
    if let Some(terminal) = terminal {
        terminal.grab_focus();
    }
}

/// Whether something between `terminal` and `root` is hidden.
fn hidden_in(terminal: &Terminal, root: &Widget) -> bool {
    let mut widget = terminal.clone().upcast::<Widget>();
    while widget != *root {
        if !widget.get_visible() {
            return true;
        }
        let Some(parent) = widget.parent() else {
            return false;
        };
        widget = parent;
    }
    false
}

/// Show or hide the title bar's Pane maximized button for the active tab.
fn show_maximized(state: &AppState, tab: Option<&Tab>) {
    let on = tab.is_some_and(|tab| tab.maximized.borrow().is_some());
    state.maximized_btn.set_visible(on);
    state.maximized_btn.remove_css_class("attention");
}

/// Hide everything in the tab but one pane. Nothing to do without splits.
fn maximize(tab: &Tab, pane_id: u32) {
    let Some(pane) = tab.panes.iter().find(|p| p.id == pane_id) else {
        return;
    };
    let mut ratios = Vec::new();
    collect_ratios(&tab.root, &mut ratios);
    if ratios.is_empty() {
        return;
    }
    let mut hidden = Vec::new();
    let mut node = terminal_tab::pane_node(&pane.terminal);
    while let Some(paned) = node.parent().and_downcast::<Paned>() {
        let other = if paned.start_child().as_ref() == Some(&node) {
            paned.end_child()
        } else {
            paned.start_child()
        };
        if let Some(other) = other {
            other.set_visible(false);
            hidden.push(other);
        }
        node = paned.upcast();
    }
    *tab.maximized.borrow_mut() = Some(Maximized {
        pane: pane_id,
        hidden,
        ratios,
    });
}

/// Show a tab's hidden panes again. False when none was maximized.
fn unmaximize(tab: &Tab) -> bool {
    let Some(maximized) = tab.maximized.borrow_mut().take() else {
        return false;
    };
    for widget in maximized.hidden {
        widget.set_visible(true);
    }
    true
}

/// Every split under `widget` with its divider position.
fn collect_ratios(widget: &Widget, ratios: &mut Vec<(Paned, f64)>) {
    if let Some(paned) = widget.downcast_ref::<Paned>() {
        ratios.push((paned.clone(), paned_ratio(paned)));
        for child in [paned.start_child(), paned.end_child()]
            .into_iter()
            .flatten()
        {
            collect_ratios(&child, ratios);
        }
    }
}

/// Put the splits back in `tab_name` before they change. The pane that was
/// maximized, if any.
fn unmaximize_by_name(state: &AppState, tab_name: &str) -> Option<u32> {
    let tabs = state.tabs.borrow();
    let (index, tab) = tabs.iter().enumerate().find(|(_, t)| t.name == tab_name)?;
    let pane = tab.maximized.borrow().as_ref().map(|m| m.pane)?;
    unmaximize(tab);
    if index == state.active.get() {
        show_maximized(state, None);
    }
    Some(pane)
}

/// Open a tab: a single new shell, or the splits and folders of `layout`.
fn add_tab_with(state: &Rc<AppState>, layout: Option<&TabLayout>) {
    let id = next_id(state);
    let name = format!("tab-{id}");
    let accent = terminal_tab::ACCENT_CLASSES[(id as usize) % terminal_tab::ACCENT_CLASSES.len()];

    let mut panes = Vec::new();
    let root: Widget = match layout {
        Some(layout) => build_layout(state, &name, &layout.root, &mut panes),
        None => {
            let command = state.pending_command.borrow_mut().take();
            let working_directory = state.pending_cwd.borrow_mut().take();
            let opts = SpawnOpts {
                working_directory,
                command,
            };
            build_pane(state, &name, opts, &mut panes)
        }
    };
    let focused_id = layout
        .and_then(|l| panes.get(l.focused_pane))
        .or(panes.first())
        .map(|p| p.id)
        .unwrap_or_default();
    let focused_terminal = panes
        .iter()
        .find(|p| p.id == focused_id)
        .map(|p| p.terminal.clone());
    let title = focused_terminal
        .as_ref()
        .map(terminal_tab::title_from_terminal)
        .unwrap_or_else(terminal_tab::default_title);

    let (pill, label, close_btn) = tab_bar::build_tab_pill(&title, accent, false);
    state.stack.add_named(&root, Some(&name));
    state.tab_strip.append(&pill);

    {
        let click = GestureClick::new();
        click.set_button(1);
        click.connect_pressed(clone!(
            #[strong]
            state,
            #[strong]
            name,
            move |gesture, n_press, x, y| {
                // Don't switch when clicking the close button.
                if let Some(widget) = gesture.widget() {
                    if let Some(picked) = widget.pick(x, y, gtk4::PickFlags::DEFAULT) {
                        let mut cur = Some(picked);
                        while let Some(w) = cur {
                            if w.is::<gtk4::Button>() || w.has_css_class("tab-close") {
                                return;
                            }
                            if w.has_css_class("tab-pill") {
                                break;
                            }
                            cur = w.parent();
                        }
                    }
                }
                select_tab_by_name(&state, &name);
                if n_press == 2 {
                    rename_tab(&state, &name);
                }
            }
        ));
        pill.add_controller(click);
    }

    {
        let s = state.clone();
        let name_c = name.clone();
        close_btn.connect_clicked(move |_| close_tab_by_name(&s, &name_c));
    }

    state.tabs.borrow_mut().push(Tab {
        name: name.clone(),
        root,
        panes,
        focused: Cell::new(focused_id),
        pill,
        label,
        custom_title: RefCell::new(None),
        broadcast: Cell::new(false),
        last_notified: Cell::new(None),
        maximized: RefCell::new(None),
    });
    if let Some(title) = layout.and_then(|l| l.title.as_deref()) {
        if let Some(tab) = state.tabs.borrow().iter().find(|t| t.name == name) {
            tab.rename(title);
        }
    }

    update_tabs_visibility(state);
    select_tab_by_name(state, &name);
    if let Some(terminal) = focused_terminal {
        terminal.grab_focus();
    }
}

/// One new shell in `tab_name`, registered in `panes`.
fn build_pane(
    state: &Rc<AppState>,
    tab_name: &str,
    opts: SpawnOpts,
    panes: &mut Vec<Pane>,
) -> Widget {
    let pane_id = next_id(state);
    let (terminal, node) = terminal_tab::create_terminal_with(&state.settings.borrow(), opts);
    wire_pane(state, tab_name, pane_id, &terminal);
    panes.push(Pane {
        id: pane_id,
        terminal: terminal.clone(),
    });
    node
}

/// Recreate a saved split tree, starting each shell in its saved folder.
fn build_layout(
    state: &Rc<AppState>,
    tab_name: &str,
    node: &Node,
    panes: &mut Vec<Pane>,
) -> Widget {
    match node {
        Node::Pane { cwd, output } => {
            let opts = SpawnOpts {
                working_directory: cwd.clone(),
                command: None,
            };
            let node = build_pane(state, tab_name, opts, panes);
            // Same main loop turn as the spawn, so it lands above the shell's
            // first prompt.
            if let (Some(text), Some(pane)) = (
                output.as_deref().and_then(session::load_output),
                panes.last(),
            ) {
                terminal_tab::show_restored_output(&pane.terminal, &text);
            }
            node
        }
        Node::Split {
            direction,
            ratio,
            start,
            end,
        } => {
            let orientation = match direction {
                SplitDirection::Horizontal => Orientation::Horizontal,
                SplitDirection::Vertical => Orientation::Vertical,
            };
            let paned = new_paned(orientation);
            let start = build_layout(state, tab_name, start, panes);
            let end = build_layout(state, tab_name, end, panes);
            paned.set_start_child(Some(&start));
            paned.set_end_child(Some(&end));
            set_paned_ratio(&paned, *ratio);
            paned.upcast()
        }
    }
}

fn new_paned(orientation: Orientation) -> Paned {
    let paned = Paned::new(orientation);
    paned.add_css_class("terminal-paned");
    paned.set_hexpand(true);
    paned.set_vexpand(true);
    // A narrow handle gets extra grab room from GTK; a wide one doesn't.
    paned.set_wide_handle(false);
    paned.set_resize_start_child(true);
    paned.set_resize_end_child(true);
    paned.set_shrink_start_child(false);
    paned.set_shrink_end_child(false);
    paned
}

fn wire_pane(state: &Rc<AppState>, tab_name: &str, pane_id: u32, terminal: &Terminal) {
    terminal_links::wire_clicks(terminal, &state.window);
    wire_broadcast(state, terminal);

    context_menu::attach_context_menu(
        terminal,
        clone!(
            #[strong]
            state,
            #[weak]
            terminal,
            move |_, y| {
                focus_pane_terminal(&state, &terminal);
                prompt_marks::remember_click(&terminal, y);
            }
        ),
    );

    {
        let s = state.clone();
        let name_c = tab_name.to_string();
        let pid = pane_id;
        terminal.connect_notify_local(
            Some("has-focus"),
            clone!(
                #[strong]
                s,
                move |term, _| {
                    if term.has_focus() {
                        focus_pane_in_tab(&s, &name_c, pid);
                    }
                }
            ),
        );
    }

    {
        let s = state.clone();
        let name_c = tab_name.to_string();
        let pid = pane_id;
        terminal.connect_window_title_changed(move |term| {
            let title = terminal_tab::title_from_terminal(term);
            let tabs = s.tabs.borrow();
            if let Some(tab) = tabs.iter().find(|t| t.name == name_c) {
                if tab.focused.get() == pid {
                    tab.show_title(&title);
                }
            }
        });
    }

    {
        let s = state.clone();
        let name_c = tab_name.to_string();
        let pid = pane_id;
        terminal.connect_child_exited(move |_, _| {
            // Ctrl+D / shell EOF: quit when this was the last live session
            // (no other panes, tabs, or nested shells left in the window).
            let alone = {
                let tabs = s.tabs.borrow();
                tabs.len() == 1
                    && tabs
                        .first()
                        .is_some_and(|t| t.panes.len() == 1 && t.panes[0].id == pid)
            };
            if alone {
                s.window.close();
            } else {
                close_pane_by_id(&s, &name_c, pid);
            }
        });
    }

    {
        let weak = Rc::downgrade(state);
        terminal.connect_bell(move |term| {
            if let Some(state) = weak.upgrade() {
                on_bell(&state, term);
            }
        });
    }

    // Ctrl+scroll zooms this pane without stealing normal scrollback.
    let weak_term = terminal.downgrade();
    let scroll = EventControllerScroll::new(
        EventControllerScrollFlags::VERTICAL | EventControllerScrollFlags::DISCRETE,
    );
    scroll.set_propagation_phase(gtk4::PropagationPhase::Capture);
    scroll.connect_scroll(move |controller, _dx, dy| {
        let Some(event) = controller.current_event() else {
            return glib::Propagation::Proceed;
        };
        if !event.modifier_state().contains(ModifierType::CONTROL_MASK) {
            return glib::Propagation::Proceed;
        }
        let delta = if dy < 0.0 {
            1
        } else if dy > 0.0 {
            -1
        } else {
            return glib::Propagation::Proceed;
        };
        if let Some(term) = weak_term.upgrade() {
            terminal_tab::zoom(&term, delta);
        }
        glib::Propagation::Stop
    });
    terminal.add_controller(scroll);

    // In-shell Ask: type `<prefix> question` (default `??`) and press Enter.
    let ask_keys = EventControllerKey::new();
    ask_keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
    ask_keys.connect_key_pressed(clone!(
        #[strong]
        state,
        #[weak]
        terminal,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |_, key, _code, _mods| {
            if key != Key::Return && key != Key::KP_Enter {
                return glib::Propagation::Proceed;
            }

            let Some(line) = ask::current_input_line(&terminal) else {
                return glib::Propagation::Proceed;
            };
            let prefix = state.settings.borrow().ask_prefix.clone();
            let Some(question) = ask::extract_shell_ask_query(&line, &prefix) else {
                return glib::Propagation::Proceed;
            };

            // Don't send Enter to the shell — clear the typed Ask line instead.
            ask::clear_shell_input_line(&terminal);

            let settings = state.settings.borrow().clone();
            ask::run_shell_ask(
                &terminal,
                &question,
                &settings,
                clone!(
                    #[strong]
                    state,
                    move || open_settings(&state)
                ),
            );

            glib::Propagation::Stop
        }
    ));
    terminal.add_controller(ask_keys);
}

fn focus_pane_terminal(state: &AppState, terminal: &Terminal) {
    let tabs = state.tabs.borrow();
    for (i, tab) in tabs.iter().enumerate() {
        if let Some(pane) = tab.panes.iter().find(|p| p.terminal == *terminal) {
            tab.focused.set(pane.id);
            let name = tab.name.clone();
            let title = terminal_tab::title_from_terminal(terminal);
            tab.show_title(&title);
            drop(tabs);
            if state.active.get() != i {
                select_tab_by_name(state, &name);
            }
            return;
        }
    }
}

thread_local! {
    /// The terminal handling a key press right now, so its input can be told
    /// apart from replies the terminal sends by itself.
    static TYPING_IN: RefCell<Option<glib::WeakRef<Terminal>>> = const { RefCell::new(None) };
    /// Set while copying input to other panes, so the copies aren't copied again.
    static BROADCASTING: Cell<bool> = const { Cell::new(false) };
}

/// Turn broadcast input on or off for the active tab.
fn toggle_broadcast(state: &AppState) {
    let tabs = state.tabs.borrow();
    let Some(tab) = tabs.get(state.active.get()) else {
        return;
    };
    tab.broadcast.set(!tab.broadcast.get());
    tab.show_broadcast();
    state.broadcast_btn.set_visible(tab.broadcast.get());
}

/// Copy what is typed or pasted in `terminal` to the other panes of its tab
/// while that tab broadcasts.
fn wire_broadcast(state: &Rc<AppState>, terminal: &Terminal) {
    let keys = gtk4::EventControllerKey::new();
    keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
    keys.connect_key_pressed(|controller, _, _, _| {
        if let Some(term) = controller.widget().and_downcast::<Terminal>() {
            TYPING_IN.with(|t| *t.borrow_mut() = Some(term.downgrade()));
            // VTE sends the key's bytes before this idle runs.
            glib::idle_add_local_once(|| TYPING_IN.with(|t| *t.borrow_mut() = None));
        }
        glib::Propagation::Proceed
    });
    terminal.add_controller(keys);

    let state = Rc::downgrade(state);
    terminal.connect_commit(move |terminal, text, _| {
        if BROADCASTING.get() {
            return;
        }
        let typing = TYPING_IN
            .with(|t| t.borrow().as_ref().and_then(|w| w.upgrade()).as_ref() == Some(terminal));
        if !is_user_input(text, typing) {
            return;
        }
        let Some(state) = state.upgrade() else {
            return;
        };
        let others = broadcast_targets(&state, terminal);
        BROADCASTING.set(true);
        for other in others {
            other.feed_child(text.as_bytes());
        }
        BROADCASTING.set(false);
    });
}

/// The other panes that get what is typed in `terminal`: none unless its tab
/// broadcasts.
fn broadcast_targets(state: &AppState, terminal: &Terminal) -> Vec<Terminal> {
    state
        .tabs
        .borrow()
        .iter()
        .find(|tab| tab.broadcast.get() && tab.panes.iter().any(|p| p.terminal == *terminal))
        .map(|tab| {
            tab.panes
                .iter()
                .map(|p| p.terminal.clone())
                .filter(|t| t != terminal)
                .collect()
        })
        .unwrap_or_default()
}

/// Whether bytes a terminal sends to its program came from the user. The
/// terminal also answers queries on its own (cursor position, colors,
/// focus changes); those all start with ESC and arrive outside a key press.
/// Pastes arrive later than the key press, but never start with ESC except
/// as a bracketed paste.
fn is_user_input(text: &str, during_key_press: bool) -> bool {
    if text == "\x1b[I" || text == "\x1b[O" {
        return false;
    }
    during_key_press || !text.starts_with('\x1b') || text.starts_with("\x1b[200~")
}

/// Ask for a new name for a tab, in a small box under its pill. Enter keeps
/// the name; an empty name goes back to the terminal's title.
fn rename_tab(state: &Rc<AppState>, tab_name: &str) {
    let (pill, current) = {
        let tabs = state.tabs.borrow();
        let Some(tab) = tabs.iter().find(|t| t.name == tab_name) else {
            return;
        };
        (tab.pill.clone(), tab.label.text().to_string())
    };
    let entry = gtk4::Entry::new();
    entry.set_text(&current);
    entry.set_placeholder_text(Some("Empty: use the terminal title"));
    entry.set_width_chars(24);
    let popover = gtk4::Popover::new();
    popover.add_css_class("tab-rename");
    popover.set_child(Some(&entry));
    // With a single tab the tab strip is hidden, so open over the terminal.
    match active_terminal(state).filter(|_| !pill.is_mapped()) {
        Some(term) => {
            popover.set_parent(&term);
            popover.set_pointing_to(Some(&gtk4::gdk::Rectangle::new(term.width() / 2, 0, 1, 1)));
        }
        None => popover.set_parent(&pill),
    }
    entry.connect_activate(clone!(
        #[strong]
        state,
        #[weak]
        popover,
        #[to_owned]
        tab_name,
        move |entry| {
            if let Some(tab) = state.tabs.borrow().iter().find(|t| t.name == tab_name) {
                tab.rename(&entry.text());
            }
            save_session(&state, false);
            popover.popdown();
        }
    ));
    popover.connect_closed(clone!(
        #[strong]
        state,
        move |popover| {
            let popover = popover.clone();
            // Unparent after the close finishes, then give the terminal focus back.
            glib::idle_add_local_once(move || popover.unparent());
            if let Some(term) = active_terminal(&state) {
                term.grab_focus();
            }
        }
    ));
    popover.popup();
    entry.grab_focus();
    entry.select_region(0, -1);
}

fn focus_pane_in_tab(state: &AppState, tab_name: &str, pane_id: u32) {
    let tabs = state.tabs.borrow();
    let Some(tab) = tabs.iter().find(|t| t.name == tab_name) else {
        return;
    };
    tab.focused.set(pane_id);
    if let Some(pane) = tab.panes.iter().find(|p| p.id == pane_id) {
        tab.show_title(&terminal_tab::title_from_terminal(&pane.terminal));
    }
}

fn select_tab_by_name(state: &AppState, name: &str) {
    let tabs = state.tabs.borrow();
    let Some(index) = tabs.iter().position(|t| t.name == name) else {
        return;
    };
    for (i, tab) in tabs.iter().enumerate() {
        if i == index {
            tab.pill.add_css_class("active");
        } else {
            tab.pill.remove_css_class("active");
        }
    }
    state.stack.set_visible_child_name(name);
    state.active.set(index);
    state
        .broadcast_btn
        .set_visible(tabs.get(index).is_some_and(|t| t.broadcast.get()));
    show_maximized(state, tabs.get(index));
    if let Some(tab) = tabs.get(index) {
        tab.pill.remove_css_class("attention");
    }
    if state.window.is_active() {
        if let Some(id) = state.notification_ids.borrow_mut().remove(name) {
            notify::close(id);
        }
    }
    if let Some(tab) = tabs.get(index) {
        let focused = tab.focused.get();
        if let Some(pane) = tab.panes.iter().find(|p| p.id == focused) {
            pane.terminal.grab_focus();
        }
    }
}

fn cycle_tab(state: &AppState, delta: isize) {
    let tabs = state.tabs.borrow();
    let n = tabs.len() as isize;
    if n <= 1 {
        return;
    }
    let next = (state.active.get() as isize + delta).rem_euclid(n) as usize;
    let name = tabs[next].name.clone();
    drop(tabs);
    select_tab_by_name(state, &name);
}

fn focus_pane_in_direction(state: &Rc<AppState>, dir: PaneDir) {
    let maximized = state
        .tabs
        .borrow()
        .get(state.active.get())
        .filter(|tab| tab.maximized.borrow().is_some())
        .map(|tab| tab.name.clone());
    if let Some(name) = maximized {
        // Show the other panes, then move once they have their places.
        unmaximize_by_name(state, &name);
        let state = state.clone();
        glib::timeout_add_local_once(Duration::from_millis(50), move || {
            focus_pane_in_direction(&state, dir)
        });
        return;
    }
    let tabs = state.tabs.borrow();
    let Some(tab) = tabs.get(state.active.get()) else {
        return;
    };
    if tab.panes.len() <= 1 {
        return;
    }
    let focused = tab.focused.get();
    let Some(current) = tab.panes.iter().find(|p| p.id == focused) else {
        return;
    };
    let root = tab.root.clone();
    let Some(origin) = current.terminal.compute_bounds(&root) else {
        return;
    };
    let ox = origin.x() + origin.width() / 2.0;
    let oy = origin.y() + origin.height() / 2.0;

    let mut best: Option<(f32, Terminal)> = None;
    for pane in &tab.panes {
        if pane.id == focused {
            continue;
        }
        let Some(bounds) = pane.terminal.compute_bounds(&root) else {
            continue;
        };
        let px = bounds.x() + bounds.width() / 2.0;
        let py = bounds.y() + bounds.height() / 2.0;
        let dx = px - ox;
        let dy = py - oy;
        let on_side = match dir {
            PaneDir::Right => dx > 0.0,
            PaneDir::Left => dx < 0.0,
            PaneDir::Down => dy > 0.0,
            PaneDir::Up => dy < 0.0,
        };
        if !on_side {
            continue;
        }
        let (primary, ortho) = match dir {
            PaneDir::Left | PaneDir::Right => (dx.abs(), dy.abs()),
            PaneDir::Up | PaneDir::Down => (dy.abs(), dx.abs()),
        };
        let score = primary + 2.0 * ortho;
        if best.as_ref().is_none_or(|(s, _)| score < *s) {
            best = Some((score, pane.terminal.clone()));
        }
    }
    drop(tabs);
    if let Some((_, terminal)) = best {
        terminal.grab_focus();
    }
}

fn split_active(state: &Rc<AppState>, orientation: Orientation) {
    let (tab_name, pane_id, terminal) = {
        let tabs = state.tabs.borrow();
        let Some(tab) = tabs.get(state.active.get()) else {
            return;
        };
        let focused = tab.focused.get();
        let Some(pane) = tab.panes.iter().find(|p| p.id == focused) else {
            return;
        };
        (tab.name.clone(), pane.id, pane.terminal.clone())
    };
    unmaximize_by_name(state, &tab_name);

    let new_pane_id = next_id(state);
    let (new_terminal, new_node) = terminal_tab::create_terminal(&state.settings.borrow());

    let paned = new_paned(orientation);

    // Panes sit in the tree as their overlays (terminal + scrollbar).
    let node = terminal_tab::pane_node(&terminal);
    let Some(parent) = node.parent() else {
        return;
    };

    // GtkPaned refuses children that still have a parent — unparent first.
    if parent == state.stack {
        state.stack.remove(&node);
        paned.set_start_child(Some(&node));
        paned.set_end_child(Some(&new_node));
        state.stack.add_named(&paned, Some(&tab_name));
        state.stack.set_visible_child_name(&tab_name);
        if let Some(tab) = state
            .tabs
            .borrow_mut()
            .iter_mut()
            .find(|t| t.name == tab_name)
        {
            tab.root = paned.clone().upcast();
        }
    } else if let Ok(parent_paned) = parent.downcast::<Paned>() {
        let was_start = parent_paned.start_child().is_some_and(|c| c == node);
        if was_start {
            parent_paned.set_start_child(Widget::NONE);
        } else {
            parent_paned.set_end_child(Widget::NONE);
        }
        paned.set_start_child(Some(&node));
        paned.set_end_child(Some(&new_node));
        if was_start {
            parent_paned.set_start_child(Some(&paned));
        } else {
            parent_paned.set_end_child(Some(&paned));
        }
    } else {
        return;
    }

    set_paned_ratio(&paned, 0.5);

    wire_pane(state, &tab_name, new_pane_id, &new_terminal);

    if let Some(tab) = state
        .tabs
        .borrow_mut()
        .iter_mut()
        .find(|t| t.name == tab_name)
    {
        tab.panes.push(Pane {
            id: new_pane_id,
            terminal: new_terminal.clone(),
        });
        tab.focused.set(new_pane_id);
        tab.show_broadcast();
    }

    let _ = pane_id;
    new_terminal.grab_focus();
}

thread_local! {
    /// Divider positions waiting for their split to get a size.
    static PENDING_RATIOS: RefCell<Vec<(glib::WeakRef<Paned>, f64)>> = const { RefCell::new(Vec::new()) };
}

fn pending_ratio(paned: &Paned) -> Option<f64> {
    PENDING_RATIOS.with_borrow(|pending| {
        pending
            .iter()
            .find(|(p, _)| p.upgrade().as_ref() == Some(paned))
            .map(|(_, ratio)| *ratio)
    })
}

/// Forget the split's waiting position, and those of splits that are gone.
fn clear_pending_ratio(paned: &Paned) {
    PENDING_RATIOS.with_borrow_mut(|pending| {
        pending.retain(|(p, _)| p.upgrade().is_some_and(|p| p != *paned));
    });
}

/// Put the divider at `ratio` of the split's size once it has one: soon, or
/// for a restored background tab, when it is first shown.
fn set_paned_ratio(paned: &Paned, ratio: f64) {
    clear_pending_ratio(paned);
    PENDING_RATIOS.with_borrow_mut(|pending| pending.push((paned.downgrade(), ratio)));
    paned.connect_map(apply_pending_ratio);
    // Nested splits are often already mapped by the time we run, so
    // connect_map alone can miss.
    apply_pending_ratio(paned);
}

fn apply_pending_ratio(paned: &Paned) {
    if pending_ratio(paned).is_none() {
        return;
    }
    let weak = paned.downgrade();
    let attempts = Cell::new(0u32);
    glib::timeout_add_local(Duration::from_millis(16), move || {
        let Some(paned) = weak.upgrade() else {
            return glib::ControlFlow::Break;
        };
        let Some(ratio) = pending_ratio(&paned) else {
            return glib::ControlFlow::Break;
        };
        let size = paned_size(&paned);
        if size > 0 {
            paned.set_position((f64::from(size) * ratio).round() as i32);
            clear_pending_ratio(&paned);
            return glib::ControlFlow::Break;
        }
        attempts.set(attempts.get() + 1);
        if attempts.get() >= 60 {
            // Not on screen; mapping it tries again.
            return glib::ControlFlow::Break;
        }
        glib::ControlFlow::Continue
    });
}

fn close_active_pane(state: &Rc<AppState>) {
    let (tab_name, pane_id) = {
        let tabs = state.tabs.borrow();
        let Some(tab) = tabs.get(state.active.get()) else {
            return;
        };
        (tab.name.clone(), tab.focused.get())
    };
    close_pane_by_id(state, &tab_name, pane_id);
}

fn close_pane_by_id(state: &Rc<AppState>, tab_name: &str, pane_id: u32) {
    let pane_count = {
        let tabs = state.tabs.borrow();
        let Some(tab) = tabs.iter().find(|t| t.name == tab_name) else {
            return;
        };
        tab.panes.len()
    };

    if pane_count <= 1 {
        close_tab_by_name(state, tab_name);
        return;
    }

    // Closing a hidden pane (its shell ended) leaves the other one maximized.
    let stays_maximized = unmaximize_by_name(state, tab_name).filter(|id| *id != pane_id);
    // A pane in a background tab must not bring that tab to the front.
    let active_name = state
        .tabs
        .borrow()
        .get(state.active.get())
        .map(|t| t.name.clone());
    let is_active = active_name.as_deref() == Some(tab_name);

    let terminal = {
        let tabs = state.tabs.borrow();
        let Some(tab) = tabs.iter().find(|t| t.name == tab_name) else {
            return;
        };
        let Some(pane) = tab.panes.iter().find(|p| p.id == pane_id) else {
            return;
        };
        pane.terminal.clone()
    };

    let terminal_widget = terminal_tab::pane_node(&terminal);
    let Some(parent) = terminal_widget.parent() else {
        return;
    };
    let Ok(parent_paned) = parent.downcast::<Paned>() else {
        return;
    };

    let start = parent_paned.start_child();
    let end = parent_paned.end_child();
    let sibling = if start.as_ref() == Some(&terminal_widget) {
        end
    } else if end.as_ref() == Some(&terminal_widget) {
        start
    } else {
        return;
    };
    let Some(sibling) = sibling else {
        return;
    };

    let Some(grandparent) = parent_paned.parent() else {
        return;
    };

    // Detach both children before reparenting the survivor.
    parent_paned.set_start_child(gtk4::Widget::NONE);
    parent_paned.set_end_child(gtk4::Widget::NONE);

    if grandparent == state.stack {
        state.stack.remove(&parent_paned);
        state.stack.add_named(&sibling, Some(tab_name));
        if is_active {
            state.stack.set_visible_child_name(tab_name);
        }
        if let Some(tab) = state
            .tabs
            .borrow_mut()
            .iter_mut()
            .find(|t| t.name == tab_name)
        {
            tab.root = sibling;
        }
    } else if let Ok(gp) = grandparent.downcast::<Paned>() {
        let was_start = gp
            .start_child()
            .is_some_and(|c| c == parent_paned.clone().upcast::<Widget>());
        if was_start {
            gp.set_start_child(Some(&sibling));
        } else {
            gp.set_end_child(Some(&sibling));
        }
    }

    let next_focus = {
        let mut tabs = state.tabs.borrow_mut();
        let Some(tab) = tabs.iter_mut().find(|t| t.name == tab_name) else {
            return;
        };
        tab.panes.retain(|p| p.id != pane_id);
        if tab.focused.get() == pane_id {
            if let Some(first) = tab.panes.first() {
                tab.focused.set(first.id);
                Some(first.terminal.clone())
            } else {
                None
            }
        } else {
            tab.panes
                .iter()
                .find(|p| p.id == tab.focused.get())
                .map(|p| p.terminal.clone())
        }
    };

    if let Some(term) = next_focus {
        let title = terminal_tab::title_from_terminal(&term);
        if let Some(tab) = state.tabs.borrow().iter().find(|t| t.name == tab_name) {
            tab.show_title(&title);
            if let Some(id) = stays_maximized {
                maximize(tab, id);
                if is_active {
                    show_maximized(state, Some(tab));
                }
            }
        }
        if is_active {
            term.grab_focus();
        }
    }
}

fn close_tab_by_name(state: &Rc<AppState>, name: &str) {
    let index = {
        let tabs = state.tabs.borrow();
        tabs.iter().position(|t| t.name == name)
    };
    let Some(index) = index else {
        return;
    };
    let layout = state
        .tabs
        .borrow()
        .get(index)
        .map(|tab| tab_layout(tab, &mut None));
    if let Some(layout) = layout {
        remember_closed(state, index, layout);
    }

    {
        let tabs = state.tabs.borrow();
        if tabs.len() == 1 {
            drop(tabs);
            // Keep at least one tab: collapse splits and respawn shell.
            reset_last_tab(state);
            return;
        }
    }

    let tab = state.tabs.borrow_mut().remove(index);
    state.tab_strip.remove(&tab.pill);
    if let Some(id) = state.notification_ids.borrow_mut().remove(&tab.name) {
        notify::close(id);
    }
    state.stack.remove(&tab.root);

    // The active tab stays active when another one closes.
    let active = state.active.get();
    if active > index {
        state.active.set(active - 1);
    }
    if active != index {
        update_tabs_visibility(state);
        let name = state
            .tabs
            .borrow()
            .get(state.active.get())
            .map(|t| t.name.clone());
        if let Some(name) = name {
            select_tab_by_name(state, &name);
        }
        return;
    }

    let new_index = if index >= state.tabs.borrow().len() {
        state.tabs.borrow().len().saturating_sub(1)
    } else {
        index
    };
    let next_name = state.tabs.borrow().get(new_index).map(|t| t.name.clone());
    if let Some(name) = next_name {
        select_tab_by_name(state, &name);
    }
    update_tabs_visibility(state);
}

fn reset_last_tab(state: &Rc<AppState>) {
    let (name, old_root, keep_terminal, keep_id) = {
        let tabs = state.tabs.borrow();
        let Some(tab) = tabs.first() else {
            return;
        };
        let focused = tab.focused.get();
        let pane = tab
            .panes
            .iter()
            .find(|p| p.id == focused)
            .or_else(|| tab.panes.first());
        let Some(pane) = pane else {
            return;
        };
        (
            tab.name.clone(),
            tab.root.clone(),
            pane.terminal.clone(),
            pane.id,
        )
    };

    // If already a single pane, just respawn.
    let pane_count = state
        .tabs
        .borrow()
        .first()
        .map(|t| t.panes.len())
        .unwrap_or(0);
    if pane_count <= 1 {
        terminal_tab::spawn_shell(&keep_terminal, &SpawnOpts::default());
        keep_terminal.grab_focus();
        return;
    }

    unmaximize_by_name(state, &name);

    // Collapse to the focused terminal as the sole root.
    let keep_node = terminal_tab::pane_node(&keep_terminal);
    if let Some(parent) = keep_node.parent() {
        if let Ok(paned) = parent.downcast::<Paned>() {
            paned.set_start_child(gtk4::Widget::NONE);
            paned.set_end_child(gtk4::Widget::NONE);
        }
    }
    state.stack.remove(&old_root);
    state.stack.add_named(&keep_node, Some(&name));
    state.stack.set_visible_child_name(&name);

    if let Some(tab) = state.tabs.borrow_mut().first_mut() {
        tab.root = keep_node.clone();
        tab.panes.retain(|p| p.id == keep_id);
        tab.focused.set(keep_id);
    }

    terminal_tab::spawn_shell(&keep_terminal, &SpawnOpts::default());
    keep_terminal.grab_focus();
}

fn close_active_tab(state: &Rc<AppState>) {
    let name = state
        .tabs
        .borrow()
        .get(state.active.get())
        .map(|t| t.name.clone());
    if let Some(name) = name {
        close_tab_by_name(state, &name);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn broadcast_copies_typing_and_pastes_but_not_terminal_replies() {
        assert!(is_user_input("a", true));
        assert!(is_user_input("\x1b[A", true));
        assert!(is_user_input("ls\r", false));
        assert!(is_user_input("\x1b[200~xyz\x1b[201~", false));
        assert!(!is_user_input("\x1b[8;41R", false));
        assert!(!is_user_input("\x1b]11;rgb:0d0e/0f1a/122c\x07", false));
        assert!(!is_user_input("\x1b[I", true));
        assert!(!is_user_input("\x1b[O", false));
    }

    #[test]
    fn dragged_tabs_pass_neighbors_at_their_middle() {
        let middles = [50.0, 150.0, 250.0, 350.0];
        assert_eq!(drop_index(&middles, 1, 150.0), 1);
        assert_eq!(drop_index(&middles, 1, 249.0), 1);
        assert_eq!(drop_index(&middles, 1, 251.0), 2);
        assert_eq!(drop_index(&middles, 1, 900.0), 3);
        assert_eq!(drop_index(&middles, 1, 51.0), 1);
        assert_eq!(drop_index(&middles, 1, 49.0), 0);
        assert_eq!(drop_index(&middles, 3, -5.0), 0);
        assert_eq!(drop_index(&[50.0], 0, 500.0), 0);
    }

    #[test]
    fn the_active_tab_is_followed_when_tabs_move() {
        // [a b c d], move 0 to 2 → [b c a d]
        assert_eq!(
            [0, 1, 2, 3].map(|i| index_after_move(i, 0, 2)),
            [2, 0, 1, 3]
        );
        // move 3 to 1 → [a d b c]
        assert_eq!(
            [0, 1, 2, 3].map(|i| index_after_move(i, 3, 1)),
            [0, 2, 3, 1]
        );
    }

    #[test]
    fn bells_are_paced_after_a_notification() {
        assert!(bell_may_notify(None));
        assert!(!bell_may_notify(Some(Duration::from_millis(200))));
        assert!(bell_may_notify(Some(BELL_NOTIFY_GAP)));
    }
}
