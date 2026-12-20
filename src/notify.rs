//! Desktop notifications for commands that finish, and bells that ring, while
//! you're elsewhere.
//!
//! Talks to `org.freedesktop.Notifications` directly. GTK's own notification
//! API expects a uniquely registered application, and El-Terminal runs one
//! process per window, so the plain D-Bus call is the dependable route.
//!
//! Clicking a notification sends `ActionInvoked` to every client on the bus;
//! each window acts only on ids it sent itself (see [`listen`]).

use gtk4::gio;
use gtk4::glib::{self, variant::ToVariant, Variant};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

const BUS_NAME: &str = "org.freedesktop.Notifications";
const OBJECT_PATH: &str = "/org/freedesktop/Notifications";
const INTERFACE: &str = "org.freedesktop.Notifications";

/// Show (or update, when `replaces` is a previous id) a notification.
/// `on_id` gets the server's id for later updates or closing.
pub fn send(summary: &str, body: &str, replaces: u32, on_id: impl FnOnce(u32) + 'static) {
    let Some(bus) = session_bus() else {
        return;
    };
    let mut hints: HashMap<String, Variant> = HashMap::new();
    // Lets desktops match the notification to the app's icon and settings.
    hints.insert("desktop-entry".into(), "el-terminal".to_variant());
    let params = (
        "El-Terminal",
        replaces,
        "el-terminal",
        summary,
        body,
        // "default" is what a click on the notification itself invokes.
        vec!["default".to_string(), "Show".to_string()],
        hints,
        -1i32,
    )
        .to_variant();
    bus.call(
        Some(BUS_NAME),
        OBJECT_PATH,
        INTERFACE,
        "Notify",
        Some(&params),
        Some(glib::VariantTy::new("(u)").expect("valid type")),
        gio::DBusCallFlags::NONE,
        -1,
        None::<&gio::Cancellable>,
        move |result| match result {
            Ok(reply) => {
                if let Some((id,)) = reply.get::<(u32,)>() {
                    on_id(id);
                }
            }
            Err(err) => eprintln!("el-terminal: notification failed: {err}"),
        },
    );
}

/// Remove a notification that is no longer useful (you came back to the tab).
pub fn close(id: u32) {
    let Some(bus) = session_bus() else {
        return;
    };
    bus.call(
        Some(BUS_NAME),
        OBJECT_PATH,
        INTERFACE,
        "CloseNotification",
        Some(&(id,).to_variant()),
        None,
        gio::DBusCallFlags::NONE,
        -1,
        None::<&gio::Cancellable>,
        |_| {},
    );
}

/// Call `on_click(id, activation_token)` when the user clicks a notification
/// (any app's: the caller checks the id is its own). The token, when the
/// server sends one, lets the window take focus on Wayland.
pub fn listen(on_click: impl Fn(u32, Option<String>) + 'static) {
    let Some(bus) = session_bus() else {
        return;
    };
    // Servers send ActivationToken just before ActionInvoked.
    let tokens: Rc<RefCell<HashMap<u32, String>>> = Rc::default();
    let pending = tokens.clone();
    bus.signal_subscribe(
        None,
        Some(INTERFACE),
        Some("ActivationToken"),
        Some(OBJECT_PATH),
        None,
        gio::DBusSignalFlags::NONE,
        move |_, _, _, _, _, params| {
            if let Some((id, token)) = params.get::<(u32, String)>() {
                pending.borrow_mut().insert(id, token);
            }
        },
    );
    bus.signal_subscribe(
        None,
        Some(INTERFACE),
        Some("ActionInvoked"),
        Some(OBJECT_PATH),
        None,
        gio::DBusSignalFlags::NONE,
        move |_, _, _, _, _, params| {
            let Some((id, _action)) = params.get::<(u32, String)>() else {
                return;
            };
            let token = tokens.borrow_mut().remove(&id);
            on_click(id, token);
        },
    );
}

fn session_bus() -> Option<gio::DBusConnection> {
    gio::bus_get_sync(gio::BusType::Session, None::<&gio::Cancellable>).ok()
}

/// Short human duration: `45s`, `2m 13s`, `1h 5m`.
pub fn format_duration(duration: Duration) -> String {
    let secs = duration.as_secs();
    let (h, m, s) = (secs / 3600, (secs % 3600) / 60, secs % 60);
    if h > 0 {
        format!("{h}h {m}m")
    } else if m > 0 {
        format!("{m}m {s}s")
    } else {
        format!("{s}s")
    }
}

/// Notification text for a finished command.
pub fn finished_text(command: &str, duration: Duration, tab_title: &str) -> (String, String) {
    let summary = format!("Finished: {command}");
    let body = format!("Took {} in “{tab_title}”", format_duration(duration));
    (summary, body)
}

/// Notification text for a terminal bell.
pub fn bell_text(tab_title: &str) -> (String, String) {
    (
        "Terminal bell".to_string(),
        format!("A program wants your attention in “{tab_title}”"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_durations_compactly() {
        assert_eq!(format_duration(Duration::from_millis(900)), "0s");
        assert_eq!(format_duration(Duration::from_secs(45)), "45s");
        assert_eq!(format_duration(Duration::from_secs(133)), "2m 13s");
        assert_eq!(format_duration(Duration::from_secs(3900)), "1h 5m");
    }

    #[test]
    fn finished_text_names_command_duration_and_tab() {
        let (summary, body) = finished_text("cargo build", Duration::from_secs(75), "~/src");
        assert_eq!(summary, "Finished: cargo build");
        assert_eq!(body, "Took 1m 15s in “~/src”");
    }
}
