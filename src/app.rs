use crate::ask::{self, AskPanel};
use crate::chrome::{self, ChromeBackground};
use crate::context_menu;
use crate::launch;
use crate::notify;
use crate::palette;
use crate::prompt_marks;
use crate::quick_select;
use crate::pty_bridge::FinishedCommand;
use crate::search_bar::SearchBar;
use crate::session::{self, Node, Session, SplitDirection, TabLayout};
use crate::settings::AppSettings;
use crate::settings_ui;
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
}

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
        self.pill.set_tooltip_text(self.custom_title.borrow().as_deref());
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
    /// Shown in the title bar while the active tab broadcasts; click to stop.
    broadcast_btn: gtk4::Button,
    search_bar: RefCell<Option<Rc<SearchBar>>>,
    palette: RefCell<Option<Rc<palette::Palette>>>,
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
    let menu_btn = tab_bar::build_menu_button();
    let status_dot = tab_bar::build_status_dot();
    let (window_controls, minimize_btn, maximize_btn, close_win_btn) =
        tab_bar::build_window_controls();

    let chrome_actions = GtkBox::new(Orientation::Horizontal, 6);
    chrome_actions.set_valign(gtk4::Align::Center);
    chrome_actions.append(&broadcast_btn);
    chrome_actions.append(&new_tab_btn);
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
        broadcast_btn: broadcast_btn.clone(),
        search_bar: RefCell::new(None),
        palette: RefCell::new(None),
        _instance_lock: instance_lock,
        notification_ids: RefCell::new(HashMap::new()),
        pending_command: RefCell::new(launch_opts.command),
        pending_cwd: RefCell::new(launch_opts.working_directory),
    });
    apply_theme_style(&state);
    terminal_tab::set_clipboard_policy(state.settings.borrow().clipboard_write);
    prompt_marks::set_separators(state.settings.borrow().prompt_separators);

    let search_bar = {
        let weak = Rc::downgrade(&state);
        SearchBar::build(move || weak.upgrade().and_then(|s| active_terminal(&s)))
    };
    terminal_overlay.add_overlay(search_bar.widget());
    *state.search_bar.borrow_mut() = Some(search_bar);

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
    install_shortcuts(app, &state);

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
                save_session(&state);
            }
            glib::Propagation::Proceed
        });
    }

    // Restore only in the first window, and not when the launch asked for a
    // specific command or folder.
    let explicit_launch =
        state.pending_command.borrow().is_some() || state.pending_cwd.borrow().is_some();
    let restored = state.settings.borrow().restore_session
        && only_window
        && !explicit_launch
        && session::load().is_some_and(|saved| restore_session(&state, &saved));
    if !restored {
        add_tab(&state);
    }
    if only_window && !explicit_launch && state.settings.borrow().show_shortcuts {
        // Still in the same main loop turn as the spawn, so this is on screen
        // before anything the shell prints.
        if let Some(pane) = state.tabs.borrow().first().and_then(|tab| tab.panes.first()) {
            pane.terminal.feed(welcome::text().as_bytes());
        }
    }
    state.window.present();
}

/// A command ended in some pane. Tell the user if they weren't watching.
fn on_command_finished(state: &Rc<AppState>, terminal: &Terminal, done: &FinishedCommand) {
    let (enabled, min_secs) = {
        let settings = state.settings.borrow();
        (settings.notify_finished_commands, settings.notify_after_secs)
    };
    if !enabled || done.duration < Duration::from_secs(u64::from(min_secs)) {
        return;
    }
    raise_attention(state, terminal, |_| true, |tab_title| {
        notify::finished_text(&done.name, done.duration, tab_title)
    });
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
        if window_active && active_tab {
            // It happened on screen.
            return;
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
/// restore is turned off).
fn save_session(state: &AppState) {
    if !state.settings.borrow().restore_session {
        session::clear();
        return;
    }
    let tabs: Vec<TabLayout> = state
        .tabs
        .borrow()
        .iter()
        .map(|tab| {
            let mut terminals = Vec::new();
            let root = layout_from_widget(&tab.root, &mut terminals);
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
        })
        .collect();
    if tabs.is_empty() {
        return;
    }
    if let Err(err) = session::save(&Session::new(state.active.get(), tabs)) {
        eprintln!("failed to save session: {err}");
    }
}

/// Describe a tab's widget tree. `terminals` collects panes in layout order.
fn layout_from_widget(widget: &Widget, terminals: &mut Vec<Terminal>) -> Node {
    if let Some(terminal) = widget.downcast_ref::<Terminal>() {
        terminals.push(terminal.clone());
        return Node::Pane {
            cwd: terminal_tab::shell_cwd(terminal),
        };
    }
    // A pane is an overlay holding the terminal and its scrollbar.
    if let Some(pane) = widget.downcast_ref::<gtk4::Overlay>() {
        if let Some(child) = pane.child() {
            return layout_from_widget(&child, terminals);
        }
    }
    if let Some(paned) = widget.downcast_ref::<Paned>() {
        let (start, end) = (paned.start_child(), paned.end_child());
        return match (start, end) {
            (Some(start), Some(end)) => {
                let (direction, size) = match paned.orientation() {
                    Orientation::Vertical => (SplitDirection::Vertical, paned.height()),
                    _ => (SplitDirection::Horizontal, paned.width()),
                };
                let ratio = if size > 0 {
                    f64::from(paned.position()) / f64::from(size)
                } else {
                    0.5
                };
                Node::Split {
                    direction,
                    ratio,
                    start: Box::new(layout_from_widget(&start, terminals)),
                    end: Box::new(layout_from_widget(&end, terminals)),
                }
            }
            (Some(only), None) | (None, Some(only)) => layout_from_widget(&only, terminals),
            (None, None) => Node::Pane { cwd: None },
        };
    }
    Node::Pane { cwd: None }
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
    menu.append(Some("Previous Tab"), Some("win.prev-tab"));
    menu.append(Some("Next Tab"), Some("win.next-tab"));
    menu.append(Some("Close Tab"), Some("win.close-tab"));
    menu.append(Some("Rename Tab…"), Some("win.rename-tab"));
    menu.append(Some("Broadcast Input to Panes"), Some("win.broadcast"));
    menu.append(Some("Split Right"), Some("win.split-right"));
    menu.append(Some("Split Down"), Some("win.split-down"));
    menu.append(Some("Find…"), Some("win.find"));
    menu.append(Some("Ask…"), Some("win.ask"));
    menu.append(Some("Explain Last Command"), Some("win.explain"));
    menu.append(Some("Command Palette…"), Some("win.palette"));
    menu.append(Some("Settings…"), Some("win.settings"));
    menu.append(Some("Quit"), Some("win.quit"));

    let popover = gtk4::PopoverMenu::from_model(Some(&menu));
    popover.set_parent(menu_btn);
    popover.set_has_arrow(false);
    popover.add_css_class("menu");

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
            let name = state.tabs.borrow().get(state.active.get()).map(|t| t.name.clone());
            if let Some(name) = name {
                rename_tab(&state, &name);
            }
        }
    ));
    state.window.add_action(&rename_action);

    let broadcast_action = gio::SimpleAction::new("broadcast", None);
    broadcast_action.connect_activate(clone!(
        #[strong]
        state,
        move |_, _| toggle_broadcast(&state)
    ));
    state.window.add_action(&broadcast_action);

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

    for (name, which) in [("copy-output", Which::Last), ("copy-output-here", Which::Clicked)] {
        let action = gio::SimpleAction::new(name, None);
        action.connect_activate(clone!(
            #[strong]
            state,
            move |_, _| copy_output(&state, which)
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
}

fn command_text(term: &Terminal, which: Which, max_chars: usize) -> Option<(String, String)> {
    match which {
        Which::Last => prompt_marks::last_command(term, max_chars),
        Which::Clicked => prompt_marks::clicked_command(term, max_chars),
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

fn explain(state: &Rc<AppState>, which: Which) {
    let Some(panel) = state.ask_panel.borrow().clone() else {
        return;
    };
    let Some(term) = active_terminal(state) else {
        return;
    };
    let selected = term
        .has_selection()
        .then(|| term.text_selected(vte4::Format::Text))
        .flatten()
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty());
    let prompt = match selected {
        Some(text) => ask::explain_prompt(None, &text),
        None => match command_text(&term, which, prompt_marks::EXPLAIN_MAX_CHARS) {
            Some((command, output)) => ask::explain_prompt(Some(&command), &output),
            None => {
                panel.notify("No command to explain yet: run one, or select some text first.");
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
                    terminal_tab::paste_clipboard(&term);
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

fn install_shortcuts(app: &Application, state: &Rc<AppState>) {
    app.set_accels_for_action("win.copy", &["<Control><Shift>c"]);
    app.set_accels_for_action("win.paste", &["<Control><Shift>v"]);
    app.set_accels_for_action("win.select-all", &["<Control><Shift>a"]);
    app.set_accels_for_action("win.new-tab", &["<Control><Shift>t"]);
    app.set_accels_for_action("win.split-right", &["<Control><Shift>r"]);
    app.set_accels_for_action("win.split-down", &["<Control><Shift>d"]);
    // Closes the focused pane; closes the tab when only one pane remains.
    app.set_accels_for_action("win.close-pane", &["<Control><Shift>w"]);
    app.set_accels_for_action("win.quit", &["<Control><Shift>q"]);
    app.set_accels_for_action("win.settings", &["<Control><Shift>comma"]);
    app.set_accels_for_action("win.ask", &["<Control><Shift>slash"]);
    app.set_accels_for_action("win.find", &["<Control><Shift>f"]);
    app.set_accels_for_action("win.broadcast", &["<Control><Shift>b"]);
    app.set_accels_for_action("win.palette", &["<Control><Shift>p"]);
    app.set_accels_for_action("win.quick-select", &["<Control><Shift>space"]);
    app.set_accels_for_action("win.prev-tab", &["<Control>Page_Up", "<Control>KP_Page_Up"]);
    app.set_accels_for_action(
        "win.next-tab",
        &["<Control>Page_Down", "<Control>KP_Page_Down"],
    );
    app.set_accels_for_action("win.focus-pane-left", &["<Alt>Left", "<Alt>KP_Left"]);
    app.set_accels_for_action("win.focus-pane-right", &["<Alt>Right", "<Alt>KP_Right"]);
    app.set_accels_for_action("win.focus-pane-up", &["<Alt>Up", "<Alt>KP_Up"]);
    app.set_accels_for_action("win.focus-pane-down", &["<Alt>Down", "<Alt>KP_Down"]);

    // Ensure VTE doesn't swallow window shortcuts before actions.
    let controller = EventControllerKey::new();
    controller.set_propagation_phase(gtk4::PropagationPhase::Capture);
    controller.connect_key_pressed(clone!(
        #[strong]
        state,
        move |_, key, _code, mods| {
            let ctrl = mods.contains(ModifierType::CONTROL_MASK);
            let shift = mods.contains(ModifierType::SHIFT_MASK);
            let alt = mods.contains(ModifierType::ALT_MASK);

            if ctrl && !shift && !alt {
                match key {
                    Key::Page_Up | Key::KP_Page_Up => {
                        cycle_tab(&state, -1);
                        return glib::Propagation::Stop;
                    }
                    Key::Page_Down | Key::KP_Page_Down => {
                        cycle_tab(&state, 1);
                        return glib::Propagation::Stop;
                    }
                    _ => {}
                }
            }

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

            if alt && !ctrl {
                match key {
                    Key::Left | Key::KP_Left => {
                        focus_pane_in_direction(&state, PaneDir::Left);
                        return glib::Propagation::Stop;
                    }
                    Key::Right | Key::KP_Right => {
                        focus_pane_in_direction(&state, PaneDir::Right);
                        return glib::Propagation::Stop;
                    }
                    Key::Up | Key::KP_Up => {
                        focus_pane_in_direction(&state, PaneDir::Up);
                        return glib::Propagation::Stop;
                    }
                    Key::Down | Key::KP_Down => {
                        focus_pane_in_direction(&state, PaneDir::Down);
                        return glib::Propagation::Stop;
                    }
                    _ => {}
                }
            }

            let ctrl_shift = ctrl && shift;
            if !ctrl_shift {
                return glib::Propagation::Proceed;
            }
            match key {
                Key::Up | Key::KP_Up | Key::Down | Key::KP_Down => {
                    let direction = if matches!(key, Key::Up | Key::KP_Up) {
                        prompt_marks::Direction::Previous
                    } else {
                        prompt_marks::Direction::Next
                    };
                    if let Some(term) = active_terminal(&state) {
                        prompt_marks::jump(&term, direction);
                    }
                    glib::Propagation::Stop
                }
                Key::c | Key::C => {
                    if let Some(term) = active_terminal(&state) {
                        terminal_tab::copy_selection(&term);
                    }
                    glib::Propagation::Stop
                }
                Key::v | Key::V => {
                    if let Some(term) = active_terminal(&state) {
                        terminal_tab::paste_clipboard(&term);
                    }
                    glib::Propagation::Stop
                }
                Key::a | Key::A => {
                    if let Some(term) = active_terminal(&state) {
                        terminal_tab::select_all(&term);
                    }
                    glib::Propagation::Stop
                }
                Key::t | Key::T => {
                    add_tab(&state);
                    glib::Propagation::Stop
                }
                Key::w | Key::W => {
                    close_active_pane(&state);
                    glib::Propagation::Stop
                }
                Key::r | Key::R => {
                    split_active(&state, Orientation::Horizontal);
                    glib::Propagation::Stop
                }
                Key::d | Key::D => {
                    split_active(&state, Orientation::Vertical);
                    glib::Propagation::Stop
                }
                Key::q | Key::Q => {
                    state.window.close();
                    glib::Propagation::Stop
                }
                Key::comma => {
                    open_settings(&state);
                    glib::Propagation::Stop
                }
                Key::slash | Key::question => {
                    toggle_ask(&state);
                    glib::Propagation::Stop
                }
                Key::e | Key::E => {
                    explain(&state, Which::Last);
                    glib::Propagation::Stop
                }
                _ => glib::Propagation::Proceed,
            }
        }
    ));
    state.window.add_controller(controller);
}

fn open_settings(state: &Rc<AppState>) {
    let current = state.settings.borrow().clone();
    settings_ui::open_settings_dialog(
        &state.window,
        &current,
        clone!(
            #[strong]
            state,
            move |preview| {
                *state.settings.borrow_mut() = preview;
                apply_settings_to_all(&state);
            }
        ),
        clone!(
            #[strong]
            state,
            move |new_settings| {
                if let Err(err) = new_settings.save() {
                    eprintln!("failed to save settings: {err}");
                }
                *state.settings.borrow_mut() = new_settings;
                apply_settings_to_all(&state);
            }
        ),
    );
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
    state
        .style_provider
        .load_from_data(&settings.style.to_css());
    state.chrome.apply_style(
        settings.style.window_radius,
        settings.style.chrome_fill,
        settings.style.window_border,
    );
}

fn apply_settings_to_all(state: &AppState) {
    apply_theme_style(state);
    let settings = state.settings.borrow().clone();
    terminal_tab::set_clipboard_policy(settings.clipboard_write);
    prompt_marks::set_separators(settings.prompt_separators);
    let tabs = state.tabs.borrow();
    for tab in tabs.iter() {
        for pane in &tab.panes {
            terminal_tab::apply_font(&pane.terminal, &settings);
            terminal_tab::apply_palette(&pane.terminal, &settings.style);
            terminal_links::set_link_color(&pane.terminal, &settings.style.accent_blue);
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
fn build_pane(state: &Rc<AppState>, tab_name: &str, opts: SpawnOpts, panes: &mut Vec<Pane>) -> Widget {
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
fn build_layout(state: &Rc<AppState>, tab_name: &str, node: &Node, panes: &mut Vec<Pane>) -> Widget {
    match node {
        Node::Pane { cwd } => {
            let opts = SpawnOpts {
                working_directory: cwd.clone(),
                command: None,
            };
            build_pane(state, tab_name, opts, panes)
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
            set_paned_ratio(&paned, orientation, *ratio);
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
        let typing = TYPING_IN.with(|t| {
            t.borrow().as_ref().and_then(|w| w.upgrade()).as_ref() == Some(terminal)
        });
        if !is_user_input(text, typing) {
            return;
        }
        let Some(state) = state.upgrade() else {
            return;
        };
        let others: Vec<Terminal> = state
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
            .unwrap_or_default();
        BROADCASTING.set(true);
        for other in others {
            other.feed_child(text.as_bytes());
        }
        BROADCASTING.set(false);
    });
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
            save_session(&state);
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

fn focus_pane_in_direction(state: &AppState, dir: PaneDir) {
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
        if best.as_ref().map_or(true, |(s, _)| score < *s) {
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

    balance_paned(&paned, orientation);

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

fn balance_paned(paned: &Paned, orientation: Orientation) {
    set_paned_ratio(paned, orientation, 0.5);
}

/// Put the divider at `ratio` of the split's size once it has one.
fn set_paned_ratio(paned: &Paned, orientation: Orientation, ratio: f64) {
    // Nested splits are often already mapped by the time we run, so connect_map
    // can miss. Retry briefly until the paned has a real size.
    let paned = paned.clone();
    let attempts = Rc::new(Cell::new(0u32));
    glib::timeout_add_local(std::time::Duration::from_millis(16), move || {
        let size = match orientation {
            Orientation::Horizontal => paned.width(),
            Orientation::Vertical => paned.height(),
            _ => return glib::ControlFlow::Break,
        };
        if size > 0 {
            paned.set_position((f64::from(size) * ratio).round() as i32);
            return glib::ControlFlow::Break;
        }
        let n = attempts.get();
        if n >= 60 {
            return glib::ControlFlow::Break;
        }
        attempts.set(n + 1);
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
        state.stack.set_visible_child_name(tab_name);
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
        }
        term.grab_focus();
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
    fn bells_are_paced_after_a_notification() {
        assert!(bell_may_notify(None));
        assert!(!bell_may_notify(Some(Duration::from_millis(200))));
        assert!(bell_may_notify(Some(BELL_NOTIFY_GAP)));
    }
}
