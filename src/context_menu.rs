use gtk4::prelude::*;
use gtk4::{gio, PopoverMenu, PositionType};

/// Which way a menu opens for a click at `y` in a window, and how far above the
/// click it starts. GTK would rather shrink a menu that doesn't fit, down to
/// nothing at the bottom of the screen, than move it.
fn place(y: i32, menu_height: i32, window_height: i32) -> (PositionType, i32) {
    if menu_height <= window_height {
        (
            PositionType::Bottom,
            (y + menu_height - window_height).max(0),
        )
    } else if y > window_height / 2 {
        (PositionType::Top, 0)
    } else {
        (PositionType::Bottom, 0)
    }
}

/// Right-click context menu for a terminal pane.
/// `on_open` gets where the click was, in the terminal's coordinates.
pub fn attach_context_menu(
    terminal: &impl IsA<gtk4::Widget>,
    on_open: impl Fn(f64, f64) + 'static,
) {
    let menu = gio::Menu::new();
    menu.append(Some("Copy"), Some("win.copy"));
    menu.append(Some("Paste"), Some("win.paste"));
    menu.append(Some("Select All"), Some("win.select-all"));
    menu.append(Some("Copy Mode"), Some("win.copy-mode"));
    menu.append(Some("Find…"), Some("win.find"));
    menu.append(Some("Copy Command Output"), Some("win.copy-output-here"));
    menu.append(Some("Save Command…"), Some("win.save-command-here"));
    menu.append(Some("Explain with Ask"), Some("win.explain-here"));

    let tab_section = gio::Menu::new();
    tab_section.append(Some("New Tab"), Some("win.new-tab"));
    tab_section.append(Some("Previous Tab"), Some("win.prev-tab"));
    tab_section.append(Some("Next Tab"), Some("win.next-tab"));
    tab_section.append(Some("Rename Tab…"), Some("win.rename-tab"));
    tab_section.append(Some("Reopen Closed Tab"), Some("win.reopen-tab"));
    tab_section.append(Some("Broadcast Input to Panes"), Some("win.broadcast"));
    tab_section.append(Some("Close Tab"), Some("win.close-tab"));
    menu.append_section(None, &tab_section);

    let split_section = gio::Menu::new();
    split_section.append(Some("Split Right"), Some("win.split-right"));
    split_section.append(Some("Split Down"), Some("win.split-down"));
    split_section.append(Some("Maximize Pane (on/off)"), Some("win.maximize-pane"));
    split_section.append(Some("Close Pane"), Some("win.close-pane"));
    menu.append_section(None, &split_section);

    let pane_section = gio::Menu::new();
    pane_section.append(Some("Focus Left"), Some("win.focus-pane-left"));
    pane_section.append(Some("Focus Right"), Some("win.focus-pane-right"));
    pane_section.append(Some("Focus Up"), Some("win.focus-pane-up"));
    pane_section.append(Some("Focus Down"), Some("win.focus-pane-down"));
    menu.append_section(None, &pane_section);

    let popover = PopoverMenu::from_model(Some(&menu));
    popover.set_parent(terminal);
    popover.set_has_arrow(false);
    // Beside the pointer, not under it.
    popover.set_halign(gtk4::Align::Start);
    popover.add_css_class("menu");

    let gesture = gtk4::GestureClick::new();
    gesture.set_button(3);
    gesture.set_propagation_phase(gtk4::PropagationPhase::Capture);

    let popover_c = popover.clone();
    gesture.connect_pressed(move |gesture, _n, x, y| {
        gesture.set_state(gtk4::EventSequenceState::Claimed);
        on_open(x, y);
        let (position, shift) = gesture
            .widget()
            .and_then(|terminal| {
                let root = terminal.root()?;
                let click = gtk4::graphene::Point::new(x as f32, y as f32);
                let click = terminal.compute_point(&root, &click)?;
                // A closed popover's own height is 0; its contents know theirs.
                let (_, menu_height, _, _) = popover_c
                    .first_child()?
                    .measure(gtk4::Orientation::Vertical, -1);
                Some(place(click.y() as i32, menu_height, root.height()))
            })
            .unwrap_or((PositionType::Bottom, 0));
        popover_c.set_position(position);
        popover_c.set_pointing_to(Some(&gtk4::gdk::Rectangle::new(
            x as i32,
            y as i32 - shift,
            1,
            1,
        )));
        popover_c.popup();
    });

    terminal.add_controller(gesture);

    // The terminal does not unparent children it did not create, so detach the
    // popover while the terminal is being disposed. Otherwise GTK warns that the
    // terminal is finalized with children left. The gesture closure keeps the
    // popover alive until then; the popover does not reference the terminal.
    terminal.as_ref().connect_destroy(move |_| {
        popover.popdown();
        popover.unparent();
    });
}

#[allow(clippy::too_many_arguments)]
pub fn install_window_actions(
    window: &gtk4::ApplicationWindow,
    on_copy: impl Fn() + 'static,
    on_paste: impl Fn() + 'static,
    on_select_all: impl Fn() + 'static,
    on_new_tab: impl Fn() + 'static,
    on_close_tab: impl Fn() + 'static,
    on_split_right: impl Fn() + 'static,
    on_split_down: impl Fn() + 'static,
    on_close_pane: impl Fn() + 'static,
) {
    let copy = gio::SimpleAction::new("copy", None);
    copy.connect_activate(move |_, _| on_copy());
    window.add_action(&copy);

    let paste = gio::SimpleAction::new("paste", None);
    paste.connect_activate(move |_, _| on_paste());
    window.add_action(&paste);

    let select_all = gio::SimpleAction::new("select-all", None);
    select_all.connect_activate(move |_, _| on_select_all());
    window.add_action(&select_all);

    let new_tab = gio::SimpleAction::new("new-tab", None);
    new_tab.connect_activate(move |_, _| on_new_tab());
    window.add_action(&new_tab);

    let close_tab = gio::SimpleAction::new("close-tab", None);
    close_tab.connect_activate(move |_, _| on_close_tab());
    window.add_action(&close_tab);

    let split_right = gio::SimpleAction::new("split-right", None);
    split_right.connect_activate(move |_, _| on_split_right());
    window.add_action(&split_right);

    let split_down = gio::SimpleAction::new("split-down", None);
    split_down.connect_activate(move |_, _| on_split_down());
    window.add_action(&split_down);

    let close_pane = gio::SimpleAction::new("close-pane", None);
    close_pane.connect_activate(move |_, _| on_close_pane());
    window.add_action(&close_pane);
}

pub fn install_navigation_actions(
    window: &gtk4::ApplicationWindow,
    on_prev_tab: impl Fn() + 'static,
    on_next_tab: impl Fn() + 'static,
    on_focus_left: impl Fn() + 'static,
    on_focus_right: impl Fn() + 'static,
    on_focus_up: impl Fn() + 'static,
    on_focus_down: impl Fn() + 'static,
) {
    let prev_tab = gio::SimpleAction::new("prev-tab", None);
    prev_tab.connect_activate(move |_, _| on_prev_tab());
    window.add_action(&prev_tab);

    let next_tab = gio::SimpleAction::new("next-tab", None);
    next_tab.connect_activate(move |_, _| on_next_tab());
    window.add_action(&next_tab);

    let focus_left = gio::SimpleAction::new("focus-pane-left", None);
    focus_left.connect_activate(move |_, _| on_focus_left());
    window.add_action(&focus_left);

    let focus_right = gio::SimpleAction::new("focus-pane-right", None);
    focus_right.connect_activate(move |_, _| on_focus_right());
    window.add_action(&focus_right);

    let focus_up = gio::SimpleAction::new("focus-pane-up", None);
    focus_up.connect_activate(move |_, _| on_focus_up());
    window.add_action(&focus_up);

    let focus_down = gio::SimpleAction::new("focus-pane-down", None);
    focus_down.connect_activate(move |_, _| on_focus_down());
    window.add_action(&focus_down);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_menu_moves_up_to_fit_the_window() {
        assert_eq!(place(100, 800, 1000), (PositionType::Bottom, 0));
        assert_eq!(place(200, 800, 1000), (PositionType::Bottom, 0));
        assert_eq!(place(990, 800, 1000), (PositionType::Bottom, 790));
    }

    #[test]
    fn a_menu_taller_than_the_window_opens_toward_the_larger_half() {
        assert_eq!(place(100, 800, 600), (PositionType::Bottom, 0));
        assert_eq!(place(590, 800, 600), (PositionType::Top, 0));
    }
}
