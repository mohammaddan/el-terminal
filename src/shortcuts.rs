//! Keyboard shortcuts for window actions, with user overrides from Settings.
//!
//! VTE eats most key presses before GTK's own accelerators see them, so the
//! window matches presses itself in the capture phase ([`Bindings::matching`])
//! and also registers the same keys as application accelerators, so menus and
//! the command palette show them.

use gtk4::gdk::{Display, Key, ModifierType};
use gtk4::prelude::*;
use std::collections::BTreeMap;

/// Window action, title shown in Settings, default accelerators.
pub const ACTIONS: &[(&str, &str, &[&str])] = &[
    ("new-tab", "New tab", &["<Control><Shift>t"]),
    ("close-tab", "Close tab", &[]),
    ("reopen-tab", "Reopen closed tab", &["<Control><Shift>z"]),
    ("rename-tab", "Rename tab", &[]),
    (
        "prev-tab",
        "Previous tab",
        &["<Control>Page_Up", "<Control>KP_Page_Up"],
    ),
    (
        "next-tab",
        "Next tab",
        &["<Control>Page_Down", "<Control>KP_Page_Down"],
    ),
    (
        "move-tab-left",
        "Move tab left",
        &["<Control><Shift>Page_Up", "<Control><Shift>KP_Page_Up"],
    ),
    (
        "move-tab-right",
        "Move tab right",
        &["<Control><Shift>Page_Down", "<Control><Shift>KP_Page_Down"],
    ),
    ("split-right", "Split right", &["<Control><Shift>r"]),
    ("split-down", "Split down", &["<Control><Shift>d"]),
    ("close-pane", "Close pane", &["<Control><Shift>w"]),
    ("maximize-pane", "Maximize pane", &["<Control><Shift>m"]),
    (
        "focus-pane-left",
        "Focus pane left",
        &["<Alt>Left", "<Alt>KP_Left"],
    ),
    (
        "focus-pane-right",
        "Focus pane right",
        &["<Alt>Right", "<Alt>KP_Right"],
    ),
    ("focus-pane-up", "Focus pane up", &["<Alt>Up", "<Alt>KP_Up"]),
    (
        "focus-pane-down",
        "Focus pane down",
        &["<Alt>Down", "<Alt>KP_Down"],
    ),
    (
        "broadcast",
        "Broadcast input to panes",
        &["<Control><Shift>b"],
    ),
    ("copy", "Copy", &["<Control><Shift>c"]),
    ("paste", "Paste", &["<Control><Shift>v"]),
    ("select-all", "Select all", &["<Control><Shift>a"]),
    ("copy-output", "Copy last command's output", &[]),
    ("save-command", "Save last command", &[]),
    (
        "saved-commands",
        "Saved commands panel",
        &["<Control><Shift>s"],
    ),
    ("quick-select", "Quick select", &["<Control><Shift>space"]),
    (
        "copy-mode",
        "Copy mode (select with the keyboard)",
        &["<Control><Shift>x"],
    ),
    ("find", "Find in scrollback", &["<Control><Shift>f"]),
    ("find-all", "Find in all tabs", &["<Control><Shift>h"]),
    ("ask", "Ask", &["<Control><Shift>slash"]),
    ("explain", "Explain last command", &["<Control><Shift>e"]),
    ("explain-failure", "Explain last failed command", &[]),
    ("previous-failure", "Go to previous failed command", &[]),
    ("palette", "Command palette", &["<Control><Shift>p"]),
    ("settings", "Settings", &["<Control><Shift>comma"]),
    ("quit", "Quit", &["<Control><Shift>q"]),
];

/// Parse an accelerator such as `<Control><Shift>t` into a lower-case key
/// and its modifiers. Works without GTK running (unlike
/// `gtk::accelerator_parse`), so it is usable in tests.
pub fn parse(accel: &str) -> Option<(Key, ModifierType)> {
    let mut rest = accel.trim();
    let mut mods = ModifierType::empty();
    while let Some(after) = rest.strip_prefix('<') {
        let (name, tail) = after.split_once('>')?;
        mods |= match name.to_ascii_lowercase().as_str() {
            "control" | "ctrl" | "ctl" | "primary" => ModifierType::CONTROL_MASK,
            "shift" | "shft" => ModifierType::SHIFT_MASK,
            "alt" | "mod1" => ModifierType::ALT_MASK,
            "super" | "meta" | "hyper" => ModifierType::SUPER_MASK,
            _ => return None,
        };
        rest = tail;
    }
    let key = Key::from_name(rest)?;
    (key != Key::VoidSymbol).then(|| (key.to_lower(), mods))
}

/// Accelerator text for a key and modifiers, in the same form as the
/// defaults (`<Control><Shift>t`).
pub fn name(key: Key, mods: ModifierType) -> Option<String> {
    let mut text = String::new();
    for (mask, tag) in [
        (ModifierType::CONTROL_MASK, "<Control>"),
        (ModifierType::SHIFT_MASK, "<Shift>"),
        (ModifierType::ALT_MASK, "<Alt>"),
        (ModifierType::SUPER_MASK, "<Super>"),
    ] {
        if mods.contains(mask) {
            text.push_str(tag);
        }
    }
    text.push_str(key.to_lower().name()?.as_str());
    Some(text)
}

/// Whether two accelerators mean the same keys.
pub fn same(a: &str, b: &str) -> bool {
    match (parse(a), parse(b)) {
        (Some(a), Some(b)) => a == b,
        _ => false,
    }
}

/// Modifiers that count for a shortcut; Caps Lock, Num Lock and the like are
/// ignored.
pub fn significant(mods: ModifierType) -> ModifierType {
    mods & (ModifierType::CONTROL_MASK
        | ModifierType::SHIFT_MASK
        | ModifierType::ALT_MASK
        | ModifierType::SUPER_MASK)
}

/// Accelerators for `action`: the user's override if there is one (an empty
/// list turns the shortcut off), otherwise the defaults. A default the user
/// gave to another action is left out, so new actions never take a key that
/// was already chosen.
pub fn accels_for(action: &str, overrides: &BTreeMap<String, Vec<String>>) -> Vec<String> {
    if let Some(custom) = overrides.get(action) {
        return custom.clone();
    }
    let mut accels = defaults_for(action);
    accels.retain(|accel| !overrides.values().flatten().any(|taken| same(taken, accel)));
    accels
}

/// The shortcuts `action` has before any changes.
pub fn defaults_for(action: &str) -> Vec<String> {
    ACTIONS
        .iter()
        .find(|(name, _, _)| *name == action)
        .map(|(_, _, defaults)| defaults.iter().map(|a| a.to_string()).collect())
        .unwrap_or_default()
}

/// Drop overrides for unknown actions, unparsable keys, and overrides equal
/// to the defaults, so settings.json only keeps real changes.
pub fn normalize(overrides: &mut BTreeMap<String, Vec<String>>) {
    overrides.retain(|action, accels| {
        let Some((_, _, defaults)) = ACTIONS.iter().find(|(name, _, _)| name == action) else {
            return false;
        };
        accels.retain(|accel| is_usable(accel));
        accels.dedup_by(|a, b| same(a, b));
        accels.len() != defaults.len()
            || accels.iter().zip(defaults.iter()).any(|(a, d)| !same(a, d))
    });
}

/// A shortcut must parse and hold Ctrl, Alt or Super, so plain typing (and
/// Shift+letter) always reaches the shell.
pub fn is_usable(accel: &str) -> bool {
    parse(accel).is_some_and(|(_, mods)| {
        mods.intersects(
            ModifierType::CONTROL_MASK | ModifierType::ALT_MASK | ModifierType::SUPER_MASK,
        )
    })
}

/// Accelerator text for a key press, as GTK writes it (`<Control><Shift>slash`).
/// Shift is recorded as a modifier and the key as its unshifted symbol, so
/// Ctrl+Shift+/ is stored as `slash`, not `question`. `None` for a press of a
/// modifier key on its own.
pub fn accel_from_press(
    display: Option<&Display>,
    key: Key,
    keycode: u32,
    mods: ModifierType,
) -> Option<String> {
    if is_modifier_key(key) {
        return None;
    }
    let base = display
        .and_then(|d| d.translate_key(keycode, ModifierType::empty(), 0))
        .map(|(base, ..)| base)
        .filter(|base| *base != Key::VoidSymbol)
        .unwrap_or(key)
        .to_lower();
    name(base, significant(mods))
}

/// Human label for an accelerator, modifiers first as the README writes
/// them (`Ctrl+Shift+T`). Without GTK running, as for `--shortcuts`, the key's
/// name isn't translated.
pub fn label(accel: &str) -> String {
    let Some((key, mods)) = parse(accel) else {
        return String::new();
    };
    let mut parts: Vec<String> = [
        (ModifierType::CONTROL_MASK, "Ctrl"),
        (ModifierType::SHIFT_MASK, "Shift"),
        (ModifierType::ALT_MASK, "Alt"),
        (ModifierType::SUPER_MASK, "Super"),
    ]
    .iter()
    .filter(|(mask, _)| mods.contains(*mask))
    .map(|(_, name)| name.to_string())
    .collect();
    let key_label = match key.to_unicode() {
        Some(c) if c.is_alphabetic() => c.to_uppercase().to_string(),
        _ if gtk4::is_initialized() => {
            gtk4::accelerator_get_label(key, ModifierType::empty()).to_string()
        }
        Some(c) if !c.is_control() && !c.is_whitespace() => c.to_string(),
        _ => {
            let name = key.name().unwrap_or_default().replace('_', " ");
            let mut chars = name.chars();
            chars
                .next()
                .map(|first| first.to_uppercase().chain(chars).collect())
                .unwrap_or_default()
        }
    };
    parts.push(key_label);
    parts.join("+")
}

fn is_modifier_key(key: Key) -> bool {
    matches!(
        key,
        Key::Shift_L
            | Key::Shift_R
            | Key::Control_L
            | Key::Control_R
            | Key::Alt_L
            | Key::Alt_R
            | Key::Meta_L
            | Key::Meta_R
            | Key::Super_L
            | Key::Super_R
            | Key::Hyper_L
            | Key::Hyper_R
            | Key::ISO_Level3_Shift
            | Key::ISO_Level5_Shift
            | Key::Caps_Lock
            | Key::Num_Lock
    )
}

/// The current shortcuts, parsed once for matching key presses.
#[derive(Default)]
pub struct Bindings {
    entries: Vec<Binding>,
}

/// What a key press does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Action(&'static str),
    /// Open the launch profile at this index.
    Profile(usize),
}

struct Binding {
    target: Target,
    key: Key,
    mods: ModifierType,
    /// Hardware keys that type `key` on the current layout, so Ctrl+Shift+/
    /// matches even though the press reports `question`.
    keycodes: Vec<u32>,
}

impl Bindings {
    /// Window actions first, so a key that is both opens the action.
    /// `profiles` holds each launch profile's shortcut (empty for none).
    pub fn new(
        display: Option<&Display>,
        overrides: &BTreeMap<String, Vec<String>>,
        profiles: &[String],
    ) -> Self {
        let actions = ACTIONS.iter().flat_map(|(action, _, _)| {
            accels_for(action, overrides)
                .into_iter()
                .map(move |accel| (Target::Action(action), accel))
        });
        let profiles = profiles
            .iter()
            .enumerate()
            .map(|(index, accel)| (Target::Profile(index), accel.clone()));
        let entries = actions
            .chain(profiles)
            .filter_map(|(target, accel)| {
                let (key, mods) = parse(&accel)?;
                let keycodes = display
                    .and_then(|d| d.map_keyval(key))
                    .map(|keys| keys.iter().map(|k| k.keycode()).collect())
                    .unwrap_or_default();
                Some(Binding {
                    target,
                    key,
                    mods: significant(mods),
                    keycodes,
                })
            })
            .collect();
        Self { entries }
    }

    /// The action bound to this key press, if any.
    #[cfg(test)]
    pub fn matching(&self, key: Key, keycode: u32, mods: ModifierType) -> Option<&'static str> {
        match self.target(key, keycode, mods)? {
            Target::Action(action) => Some(action),
            Target::Profile(_) => None,
        }
    }

    /// The action or profile bound to this key press, if any.
    pub fn target(&self, key: Key, keycode: u32, mods: ModifierType) -> Option<Target> {
        let mods = significant(mods);
        let key = key.to_lower();
        self.entries
            .iter()
            .find(|b| b.mods == mods && (b.key == key || b.keycodes.contains(&keycode)))
            .map(|b| b.target)
    }
}

/// Register the shortcuts as application accelerators (for menus and the
/// command palette).
pub fn apply_accels(app: &impl IsA<gtk4::Application>, overrides: &BTreeMap<String, Vec<String>>) {
    for (action, _, _) in ACTIONS {
        let accels = accels_for(action, overrides);
        let refs: Vec<&str> = accels.iter().map(String::as_str).collect();
        app.set_accels_for_action(&format!("win.{action}"), &refs);
    }
}

/// Keys the window handles itself (zoom, prompt jumps), which can't be
/// given to an action.
pub fn is_reserved(accel: &str) -> bool {
    let Some((key, mods)) = parse(accel) else {
        return false;
    };
    let ctrl = mods.contains(ModifierType::CONTROL_MASK);
    let shift = mods.contains(ModifierType::SHIFT_MASK);
    let other = mods.intersects(ModifierType::ALT_MASK | ModifierType::SUPER_MASK);
    if !ctrl || other {
        return false;
    }
    match key {
        Key::equal | Key::plus | Key::KP_Add => true,
        Key::minus | Key::KP_Subtract | Key::_0 | Key::KP_0 => !shift,
        Key::Up | Key::Down | Key::KP_Up | Key::KP_Down => shift,
        _ => false,
    }
}

/// A warning when `accel` is a key programs in the terminal use themselves
/// (Ctrl+C, Ctrl+D, Alt+B in the shell…): the shortcut takes it from them.
pub fn shell_warning(accel: &str) -> Option<String> {
    let (key, mods) = parse(accel)?;
    let printable = key.to_unicode().is_some_and(|c| !c.is_whitespace());
    let only = |mask| mods == mask;
    if printable && (only(ModifierType::CONTROL_MASK) || only(ModifierType::ALT_MASK)) {
        return Some(format!(
            "Programs in the terminal no longer get {} (the shell and editors use keys like this).",
            label(accel)
        ));
    }
    None
}

/// The other action already using `accel`, if any.
pub fn conflict(
    action: &str,
    accel: &str,
    overrides: &BTreeMap<String, Vec<String>>,
) -> Option<&'static str> {
    parse(accel)?;
    ACTIONS
        .iter()
        .filter(|(name, _, _)| *name != action)
        .find(|(name, _, _)| accels_for(name, overrides).iter().any(|a| same(a, accel)))
        .map(|(name, _, _)| *name)
}

pub fn title(action: &str) -> &'static str {
    ACTIONS
        .iter()
        .find(|(name, _, _)| *name == action)
        .map(|(_, title, _)| *title)
        .unwrap_or("")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn overrides(pairs: &[(&str, &[&str])]) -> BTreeMap<String, Vec<String>> {
        pairs
            .iter()
            .map(|(a, k)| (a.to_string(), k.iter().map(|s| s.to_string()).collect()))
            .collect()
    }

    #[test]
    fn every_action_is_listed_once_with_parsable_defaults() {
        let mut seen = std::collections::HashSet::new();
        for (action, title, defaults) in ACTIONS {
            assert!(seen.insert(*action), "{action} listed twice");
            assert!(!title.is_empty());
            for accel in *defaults {
                assert!(is_usable(accel), "{action}: {accel}");
            }
        }
    }

    #[test]
    fn overrides_replace_defaults_and_empty_turns_off() {
        let custom = overrides(&[("new-tab", &["<Control><Alt>n"]), ("quit", &[])]);
        assert_eq!(accels_for("new-tab", &custom), vec!["<Control><Alt>n"]);
        assert!(accels_for("quit", &custom).is_empty());
        assert_eq!(accels_for("find", &custom), vec!["<Control><Shift>f"]);
    }

    #[test]
    fn a_default_gives_way_to_a_key_the_user_chose() {
        let custom = overrides(&[("new-tab", &["<Control><Shift>m"])]);
        assert!(accels_for("maximize-pane", &custom).is_empty());
        assert_eq!(defaults_for("maximize-pane"), vec!["<Control><Shift>m"]);
        let bindings = Bindings::new(None, &custom, &[]);
        let ctrl_shift = ModifierType::CONTROL_MASK | ModifierType::SHIFT_MASK;
        assert_eq!(bindings.matching(Key::M, 0, ctrl_shift), Some("new-tab"));
    }

    #[test]
    fn normalize_keeps_only_real_changes() {
        let mut custom = overrides(&[
            ("new-tab", &["<Control><Shift>t"]),
            ("nonsense", &["<Control>x"]),
            ("find", &["x", "<Control><Alt>f"]),
            ("quit", &[]),
        ]);
        normalize(&mut custom);
        assert_eq!(
            custom,
            overrides(&[("find", &["<Control><Alt>f"]), ("quit", &[])])
        );
    }

    #[test]
    fn shortcuts_need_ctrl_alt_or_super() {
        assert!(!is_usable("a"));
        assert!(!is_usable("<Shift>a"));
        assert!(is_usable("<Control>a"));
        assert!(is_usable("<Alt>Left"));
        assert!(!is_usable("not a key"));
    }

    #[test]
    fn presses_match_by_key_and_modifiers() {
        let custom = overrides(&[("new-tab", &["<Control><Alt>n"])]);
        let profiles = [
            "<Control><Alt>1".to_string(),
            String::new(),
            "<Control><Shift>f".into(),
        ];
        let bindings = Bindings::new(None, &custom, &profiles);
        let ctrl_shift = ModifierType::CONTROL_MASK | ModifierType::SHIFT_MASK;
        let ctrl_alt = ModifierType::CONTROL_MASK | ModifierType::ALT_MASK;
        assert_eq!(
            bindings.target(Key::_1, 0, ctrl_alt),
            Some(Target::Profile(0))
        );
        assert_eq!(bindings.matching(Key::_1, 0, ctrl_alt), None);
        // Shifted letters report upper case.
        assert_eq!(bindings.matching(Key::F, 0, ctrl_shift), Some("find"));
        // Caps Lock doesn't matter.
        assert_eq!(
            bindings.matching(Key::F, 0, ctrl_shift | ModifierType::LOCK_MASK),
            Some("find")
        );
        assert_eq!(
            bindings.matching(
                Key::n,
                0,
                ModifierType::CONTROL_MASK | ModifierType::ALT_MASK
            ),
            Some("new-tab")
        );
        // The old default is gone.
        assert_eq!(bindings.matching(Key::T, 0, ctrl_shift), None);
        assert_eq!(
            bindings.matching(Key::f, 0, ModifierType::CONTROL_MASK),
            None
        );
    }

    #[test]
    fn accelerators_parse_and_print_the_same_way() {
        assert_eq!(
            parse("<Control><Shift>T"),
            Some((
                Key::t,
                ModifierType::CONTROL_MASK | ModifierType::SHIFT_MASK
            ))
        );
        assert_eq!(
            parse("<Ctrl>Page_Up"),
            Some((Key::Page_Up, ModifierType::CONTROL_MASK))
        );
        assert_eq!(parse("<Bogus>a"), None);
        assert_eq!(parse("<Control>"), None);
        assert_eq!(
            name(
                Key::question,
                ModifierType::SHIFT_MASK | ModifierType::CONTROL_MASK
            )
            .as_deref(),
            Some("<Control><Shift>question")
        );
        assert!(same("<Shift><Control>t", "<Control><Shift>T"));
        for (_, _, defaults) in ACTIONS {
            for accel in *defaults {
                // Some keys have two names (KP_Page_Down is KP_Next).
                let (key, mods) = parse(accel).unwrap();
                assert!(same(&name(key, mods).unwrap(), accel), "{accel}");
            }
        }
    }

    #[test]
    fn zoom_and_prompt_jumps_are_reserved() {
        for accel in [
            "<Control>equal",
            "<Control><Shift>plus",
            "<Control>minus",
            "<Control>0",
            "<Control><Shift>Up",
            "<Control><Shift>KP_Down",
        ] {
            assert!(is_reserved(accel), "{accel}");
        }
        for accel in [
            "<Control><Alt>equal",
            "<Control>Up",
            "<Control><Shift>t",
            "<Control><Shift>0",
        ] {
            assert!(!is_reserved(accel), "{accel}");
        }
        for (_, _, defaults) in ACTIONS {
            assert!(defaults.iter().all(|a| !is_reserved(a)));
        }
    }

    #[test]
    fn conflicts_name_the_other_action() {
        let none = BTreeMap::new();
        assert_eq!(
            conflict("new-tab", "<Control><Shift>f", &none),
            Some("find")
        );
        assert_eq!(conflict("find", "<Control><Shift>f", &none), None);
        assert_eq!(conflict("new-tab", "<Control><Alt>n", &none), None);
    }
}
