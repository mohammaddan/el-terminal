//! The shortcut list with the logo beside it: shown when the first window
//! opens, and printed by `el-terminal --shortcuts`.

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
const ACTION_WIDTH: usize = 23;
/// Blank columns between the logo and the list.
const LOGO_SPACE: usize = 4;
/// Width counted on when the pane's real one isn't known yet.
pub const DEFAULT_WIDTH: usize = 80;
/// The same for a pane that shares its tab with others.
pub const SPLIT_WIDTH: usize = 41;

const LOGO: [&str; 9] = [
    "              ▀▜██████▄▖  ",
    "▐█▙▖                   ▀█▖",
    " ▀██▙▖             ▗█▄  ▐█",
    "   ▀██▙▖          ▝▀█▀▘ ▐█",
    "   ▗▟██▘                ▐█",
    " ▗▟██▀          ▄▄      ▟▛",
    "▐█▛▘  ▗▄▄▄▄▄▄▖        ▄▟▛▘",
    "       ▀▀▀▀▀▀    █▗▟▛▀▀▘  ",
    "                 ▀▀▘      ",
];
const LOGO_WIDTH: usize = 26;
/// The logo's colors from left to right: column, then red, green and blue.
const LOGO_COLORS: [(usize, [u8; 3]); 5] = [
    (0, [140, 220, 130]),
    (7, [45, 215, 185]),
    (13, [75, 170, 220]),
    (17, [130, 115, 215]),
    (25, [170, 95, 235]),
];

/// One line of the list, with and without its colors.
#[derive(Clone, Default)]
struct Line {
    styled: String,
    plain: String,
}

impl Line {
    fn push(&mut self, text: &str) {
        self.styled.push_str(text);
        self.plain.push_str(text);
    }

    fn push_styled(&mut self, style: &str, text: &str) {
        self.styled.push_str(&format!("\x1b[{style}m{text}\x1b[0m"));
        self.plain.push_str(text);
    }

    fn width(&self) -> usize {
        self.plain.chars().count()
    }
}

/// The list for a new pane: what to feed the terminal, and the same lines as
/// they read on screen. It is ordinary text: it scrolls away, and `clear`
/// removes it.
pub fn text(shortcuts: &BTreeMap<String, Vec<String>>, width: usize) -> (String, Vec<String>) {
    let lines = lines(&rows(|action| key_label(action, shortcuts)), width);
    let mut styled = String::new();
    for line in &lines {
        styled.push_str(&line.styled);
        styled.push_str("\r\n");
    }
    styled.push_str("\r\n");
    (styled, lines.into_iter().map(|line| line.plain).collect())
}

/// Print the list, for `el-terminal --shortcuts`. Without colors when the
/// output goes to a file or another program.
pub fn print(shortcuts: &BTreeMap<String, Vec<String>>) {
    use std::io::{IsTerminal, Write};
    let mut out = std::io::stdout();
    let tty = out.is_terminal();
    let width = tty.then(terminal_width).flatten().unwrap_or(DEFAULT_WIDTH);
    for line in lines(&rows(|action| key_label(action, shortcuts)), width) {
        let text = if tty { &line.styled } else { &line.plain };
        // The reader may stop early (`| head`).
        if writeln!(out, "{}", text.trim_end()).is_err() {
            return;
        }
    }
}

fn terminal_width() -> Option<usize> {
    let mut size: libc::winsize = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::ioctl(libc::STDOUT_FILENO, libc::TIOCGWINSZ, &mut size) };
    (rc == 0 && size.ws_col > 0).then_some(usize::from(size.ws_col))
}

fn key_label(action: &str, shortcuts: &BTreeMap<String, Vec<String>>) -> Option<String> {
    crate::shortcuts::accels_for(action, shortcuts)
        .first()
        .map(|accel| crate::shortcuts::label(accel))
}

/// `text` without the first place where `lines` follow each other. Used to
/// save a pane's output without the list, which the next start shows anew.
pub fn remove_lines(text: &str, lines: &[String]) -> String {
    let all: Vec<&str> = text.split('\n').collect();
    let found = (!lines.is_empty())
        .then(|| {
            all.windows(lines.len()).position(|window| {
                window
                    .iter()
                    .zip(lines)
                    .all(|(a, b)| a.trim_end() == b.trim_end())
            })
        })
        .flatten();
    let Some(at) = found else {
        return text.to_string();
    };
    let mut rest = at + lines.len();
    // The blank line under it goes too.
    if all.get(rest).is_some_and(|line| line.trim().is_empty()) {
        rest += 1;
    }
    [&all[..at], &all[rest..]].concat().join("\n")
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

/// The list beside the logo, in two columns if they fit, or on its own.
fn lines(rows: &[(String, &str)], width: usize) -> Vec<Line> {
    for per_line in [2, 1] {
        let list = list(rows, per_line);
        if list.iter().map(Line::width).max().unwrap_or(0) + LOGO_SPACE + LOGO_WIDTH <= width {
            return with_logo(list);
        }
    }
    list(rows, 1)
}

fn list(rows: &[(String, &str)], per_line: usize) -> Vec<Line> {
    let widest = rows
        .iter()
        .map(|(keys, _)| keys.chars().count())
        .max()
        .unwrap_or(0);
    let key_width = MIN_KEY_WIDTH.max(widest + 2);
    let mut title = Line::default();
    title.push_styled("1", "Shortcuts");
    let mut out = vec![title];
    for entries in rows.chunks(per_line) {
        let mut line = Line::default();
        line.push("  ");
        for (i, (keys, what)) in entries.iter().enumerate() {
            line.push_styled("34", &format!("{keys:<key_width$}"));
            if i + 1 < entries.len() {
                line.push(&format!("{what:<ACTION_WIDTH$}"));
            } else {
                line.push(what);
            }
        }
        out.push(line);
    }
    let mut hint = Line::default();
    hint.push_styled("2", "Again: el-terminal --shortcuts");
    out.push(hint);
    out
}

/// Put the logo to the left of the list, centered on its height.
fn with_logo(mut list: Vec<Line>) -> Vec<Line> {
    if list.len() < LOGO.len() {
        list.resize(LOGO.len(), Line::default());
    }
    let top = (list.len() - LOGO.len()) / 2;
    list.into_iter()
        .enumerate()
        .map(|(row, entry)| {
            let art = row.checked_sub(top).and_then(|row| LOGO.get(row));
            let mut line = Line::default();
            for (x, c) in art.unwrap_or(&"").chars().enumerate() {
                if c == ' ' {
                    line.push(" ");
                } else {
                    let [r, g, b] = logo_color(x);
                    line.push_styled(&format!("38;2;{r};{g};{b}"), &c.to_string());
                }
            }
            line.push(&" ".repeat(LOGO_WIDTH + LOGO_SPACE - line.width()));
            line.styled.push_str(&entry.styled);
            line.plain.push_str(&entry.plain);
            line
        })
        .collect()
}

fn logo_color(x: usize) -> [u8; 3] {
    let next = LOGO_COLORS
        .iter()
        .position(|(at, _)| *at > x)
        .unwrap_or(LOGO_COLORS.len() - 1)
        .max(1);
    let ((from, a), (to, b)) = (LOGO_COLORS[next - 1], LOGO_COLORS[next]);
    let part = (x - from) as f32 / (to - from) as f32;
    std::array::from_fn(|i| {
        (f32::from(a[i]) + (f32::from(b[i]) - f32::from(a[i])) * part).round() as u8
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(rows: &[(String, &str)], width: usize) -> Vec<String> {
        lines(rows, width).into_iter().map(|l| l.plain).collect()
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
    fn the_list_and_logo_fit_the_width() {
        let rows = rows(default_label);
        for (width, height, logo) in [
            (120, 9, true),
            (80, 16, true),
            (60, 16, false),
            (41, 16, false),
        ] {
            let lines = plain(&rows, width);
            assert_eq!(lines.len(), height, "{width}: {lines:#?}");
            assert!(lines.iter().all(|l| l.chars().count() <= width), "{width}");
            assert_eq!(lines.iter().any(|l| l.contains('█')), logo, "{width}");
        }
        let lines = plain(&rows, 120);
        assert!(lines[2].contains("Ctrl+PgUp/PgDn"), "{}", lines[2]);
        assert!(lines[3].contains("Ctrl+Shift+R/D") && lines[3].contains("Alt+Arrows"));
        assert!(LOGO.iter().all(|l| l.chars().count() == LOGO_WIDTH));
    }

    #[test]
    fn the_saved_output_leaves_the_list_out() {
        let list = plain(&rows(default_label), 80);
        let shown: Vec<&str> = list.iter().map(|l| l.trim_end()).collect();
        let text = format!("before\n{}\n\n$ ls\na", shown.join("\n"));
        assert_eq!(remove_lines(&text, &list), "before\n$ ls\na");
        assert_eq!(remove_lines("$ ls\na", &list), "$ ls\na");
        assert_eq!(remove_lines("a", &[]), "a");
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
        assert_eq!(plain(&rows, 80).len(), 1 + rows.len() + 1);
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
