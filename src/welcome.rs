//! The short shortcut list shown in the first tab of the first window.

use std::collections::BTreeMap;

/// How an entry's keys are written.
enum Keys {
    /// The current shortcuts of these window actions, joined.
    Actions(&'static [&'static str]),
    /// Keys that can't be changed.
    Fixed(&'static str),
}

const ENTRIES: [(Keys, &str); 14] = [
    (Keys::Actions(&["palette"]), "All commands"),
    (Keys::Actions(&["quick-select"]), "Quick select"),
    (Keys::Actions(&["new-tab"]), "New tab"),
    (Keys::Actions(&["prev-tab", "next-tab"]), "Switch tab"),
    (
        Keys::Actions(&["split-right", "split-down"]),
        "Split right/down",
    ),
    (
        Keys::Actions(&[
            "focus-pane-left",
            "focus-pane-right",
            "focus-pane-up",
            "focus-pane-down",
        ]),
        "Move between panes",
    ),
    (Keys::Actions(&["find"]), "Search scrollback"),
    (Keys::Actions(&["find-all"]), "Search all tabs"),
    (Keys::Fixed("Ctrl+Shift+↑/↓"), "Jump between commands"),
    (Keys::Actions(&["copy", "paste"]), "Copy / paste"),
    (Keys::Actions(&["copy-mode"]), "Copy mode"),
    (Keys::Fixed("Ctrl+=/-/0"), "Zoom"),
    (Keys::Actions(&["ask"]), "Ask panel"),
    (Keys::Actions(&["settings"]), "Settings"),
];

const MIN_KEY_WIDTH: usize = 18;
const ACTION_WIDTH: usize = 19;
const MAX_WIDTH: usize = 80;

/// Terminal output (with colors from the theme's palette) for the list, with
/// the keys as set in Settings. It is ordinary text: it scrolls away, and
/// `clear` removes it.
pub fn text(shortcuts: &BTreeMap<String, Vec<String>>) -> String {
    render(&rows(|action| {
        crate::shortcuts::accels_for(action, shortcuts)
            .first()
            .map(|accel| crate::shortcuts::label(accel))
    }))
}

/// Keys and what they do. Actions without a shortcut are left out.
fn rows(label: impl Fn(&str) -> Option<String>) -> Vec<(String, &'static str)> {
    ENTRIES
        .iter()
        .filter_map(|(keys, what)| {
            let keys = match keys {
                Keys::Fixed(keys) => keys.to_string(),
                Keys::Actions(actions) => join(
                    actions
                        .iter()
                        .filter_map(|action| label(action))
                        .map(|l| l.replace("Page Up", "PgUp").replace("Page Down", "PgDn"))
                        .filter(|l| !l.is_empty())
                        .collect(),
                ),
            };
            (!keys.is_empty()).then_some((keys, *what))
        })
        .collect()
}

/// `Ctrl+Shift+R` and `Ctrl+Shift+D` become `Ctrl+Shift+R/D`; keys with
/// different modifiers are listed in full.
fn join(labels: Vec<String>) -> String {
    let split = |label: &str| {
        // The last `+` that is followed by something, so `Ctrl++` works.
        let end = label.char_indices().next_back().map_or(0, |(i, _)| i);
        let at = label[..end].rfind('+').map_or(0, |i| i + 1);
        (label[..at].to_string(), label[at..].to_string())
    };
    let parts: Vec<(String, String)> = labels.iter().map(|l| split(l)).collect();
    let Some((prefix, _)) = parts.first() else {
        return String::new();
    };
    if !parts.iter().all(|(p, _)| p == prefix) {
        return labels.join(" / ");
    }
    let keys: Vec<&str> = parts.iter().map(|(_, key)| key.as_str()).collect();
    if keys == ["Left", "Right", "Up", "Down"] {
        return format!("{prefix}Arrows");
    }
    format!("{prefix}{}", keys.join("/"))
}

fn render(rows: &[(String, &str)]) -> String {
    let widest = rows
        .iter()
        .map(|(keys, _)| keys.chars().count())
        .max()
        .unwrap_or(0);
    let key_width = MIN_KEY_WIDTH.max(widest + 2);
    let longest_action = rows
        .iter()
        .map(|(_, what)| what.chars().count())
        .max()
        .unwrap_or(0);
    // Two side by side, unless long keys make that wider than a default window.
    let per_line = if 2 + key_width * 2 + ACTION_WIDTH + longest_action <= MAX_WIDTH {
        2
    } else {
        1
    };
    let mut out = String::from("\x1b[1mShortcuts\x1b[0m\r\n");
    for line in rows.chunks(per_line) {
        out.push_str("  ");
        for (i, (keys, what)) in line.iter().enumerate() {
            out.push_str(&format!("\x1b[34m{keys:<key_width$}\x1b[0m"));
            if i + 1 < line.len() {
                out.push_str(&format!("{what:<ACTION_WIDTH$}"));
            } else {
                out.push_str(what);
            }
        }
        out.push_str("\r\n");
    }
    out.push_str("\r\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(text: &str) -> Vec<String> {
        text.replace("\x1b[34m", "")
            .replace("\x1b[1m", "")
            .replace("\x1b[0m", "")
            .split("\r\n")
            .map(str::to_string)
            .collect()
    }

    fn default_label(action: &str) -> Option<String> {
        let accel = crate::shortcuts::accels_for(action, &BTreeMap::new())
            .first()?
            .clone();
        let (key, mods) = accel.rsplit_once('>').map(|(m, k)| (k, format!("{m}>")))?;
        let mods = mods
            .replace("<Control>", "Ctrl+")
            .replace("<Shift>", "Shift+")
            .replace("<Alt>", "Alt+");
        let key = match key {
            "slash" => "/".into(),
            "comma" => ",".into(),
            "Page_Up" => "Page Up".into(),
            "Page_Down" => "Page Down".into(),
            "space" => "Space".into(),
            k if k.len() == 1 => k.to_uppercase(),
            k => k.to_string(),
        };
        Some(format!("{mods}{key}"))
    }

    #[test]
    fn default_rows_fit_80_columns_two_by_two() {
        let lines = plain(&render(&rows(default_label)));
        assert_eq!(lines.len(), 1 + 7 + 2);
        assert!(
            lines.iter().all(|l| l.chars().count() <= MAX_WIDTH),
            "{lines:?}"
        );
        assert!(lines[2].contains("Ctrl+PgUp/PgDn"), "{}", lines[2]);
        assert!(lines[3].contains("Ctrl+Shift+R/D") && lines[3].contains("Alt+Arrows"));
    }

    #[test]
    fn changed_keys_are_shown_and_unset_ones_left_out() {
        let rows = rows(|action| match action {
            "new-tab" => Some("Ctrl+Alt+N".into()),
            "ask" => None,
            other => default_label(other),
        });
        assert!(rows.contains(&("Ctrl+Alt+N".into(), "New tab")));
        assert!(!rows.iter().any(|(_, what)| *what == "Ask panel"));
    }

    #[test]
    fn long_keys_fall_back_to_one_per_line() {
        let rows = rows(|_| Some("Ctrl+Shift+Alt+Super+F12".into()));
        let lines = plain(&render(&rows));
        assert_eq!(lines.len(), 1 + rows.len() + 2);
    }

    #[test]
    fn keys_join_on_shared_modifiers() {
        let join = |l: &[&str]| join(l.iter().map(|s| s.to_string()).collect());
        assert_eq!(join(&["Ctrl+Shift+C", "Ctrl+Shift+V"]), "Ctrl+Shift+C/V");
        assert_eq!(join(&["Ctrl+C", "Alt+V"]), "Ctrl+C / Alt+V");
        assert_eq!(join(&["Ctrl++"]), "Ctrl++");
        assert_eq!(join(&["F11"]), "F11");
        assert_eq!(join(&[]), "");
    }
}
