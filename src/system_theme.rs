//! Whether the desktop is in light or dark mode, from the settings portal
//! (`org.freedesktop.appearance` `color-scheme`), which GNOME, KDE and the
//! portals used with niri, Sway and others all provide.

use gtk4::gio;
use gtk4::glib::{self, variant::ToVariant};
use std::cell::Cell;

const BUS_NAME: &str = "org.freedesktop.portal.Desktop";
const OBJECT_PATH: &str = "/org/freedesktop/portal/desktop";
const INTERFACE: &str = "org.freedesktop.portal.Settings";
const NAMESPACE: &str = "org.freedesktop.appearance";
const KEY: &str = "color-scheme";

/// How long the first window may wait for the answer, so it opens in the right
/// colors instead of changing right after.
const FIRST_ANSWER_MS: i32 = 200;

thread_local! {
    static LIGHT: Cell<bool> = const { Cell::new(false) };
    static WATCHING: Cell<bool> = const { Cell::new(false) };
}

/// Whether the desktop is in light mode; false until it is known.
pub fn is_light() -> bool {
    LIGHT.get()
}

/// Find out the current mode and call `on_change` whenever it changes. Only
/// the first call does anything.
pub fn watch(on_change: impl Fn() + Clone + 'static) {
    if WATCHING.replace(true) {
        return;
    }
    let Ok(bus) = gio::bus_get_sync(gio::BusType::Session, None::<&gio::Cancellable>) else {
        return;
    };
    let changed = on_change.clone();
    bus.signal_subscribe(
        Some(BUS_NAME),
        Some(INTERFACE),
        Some("SettingChanged"),
        Some(OBJECT_PATH),
        None,
        gio::DBusSignalFlags::NONE,
        move |_, _, _, _, _, params| {
            let Some((namespace, key, value)) = params.get::<(String, String, glib::Variant)>()
            else {
                return;
            };
            if namespace == NAMESPACE && key == KEY {
                update(&value, &changed);
            }
        },
    );

    let args = (NAMESPACE, KEY).to_variant();
    let quick = bus.call_sync(
        Some(BUS_NAME),
        OBJECT_PATH,
        INTERFACE,
        "Read",
        Some(&args),
        None,
        gio::DBusCallFlags::NONE,
        FIRST_ANSWER_MS,
        None::<&gio::Cancellable>,
    );
    match quick {
        Ok(reply) => update(&reply, &on_change),
        // The portal may still be starting (at login): wait in the background.
        Err(err) if err.matches(gio::IOErrorEnum::TimedOut) => bus.call(
            Some(BUS_NAME),
            OBJECT_PATH,
            INTERFACE,
            "Read",
            Some(&args),
            None,
            gio::DBusCallFlags::NONE,
            -1,
            None::<&gio::Cancellable>,
            move |reply| {
                if let Ok(reply) = reply {
                    update(&reply, &on_change);
                }
            },
        ),
        Err(_) => {}
    }
}

fn update(value: &glib::Variant, on_change: &impl Fn()) {
    let Some(scheme) = scheme(value) else {
        return;
    };
    let light = scheme_is_light(scheme);
    if LIGHT.replace(light) != light {
        on_change();
    }
}

/// The number inside however many variants and tuples the portal wrapped it
/// in (`Read` replies with a variant in a variant).
fn scheme(value: &glib::Variant) -> Option<u32> {
    if let Some(number) = value.get::<u32>() {
        return Some(number);
    }
    if value.is_container() && value.n_children() == 1 {
        return scheme(&value.child_value(0));
    }
    None
}

/// 1 is dark, 2 is light, and 0 no preference, which is what GNOME sends in
/// its light mode.
fn scheme_is_light(scheme: u32) -> bool {
    scheme != 1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_scheme_is_found_however_it_is_wrapped() {
        let number = 1u32.to_variant();
        let nested = glib::Variant::from_variant(&glib::Variant::from_variant(&number));
        let reply = glib::Variant::tuple_from_iter([nested]);
        assert_eq!(scheme(&reply), Some(1));
        assert_eq!(scheme(&number), Some(1));
        assert_eq!(scheme(&"dark".to_variant()), None);
    }

    #[test]
    fn only_dark_is_dark() {
        assert!(!scheme_is_light(1));
        assert!(scheme_is_light(0));
        assert!(scheme_is_light(2));
    }
}
