//! The short shortcut list shown in the first tab of the first window.

/// Keys and what they do. Two fit side by side in a default-size window.
const SHORTCUTS: [[(&str, &str); 2]; 6] = [
    [("Ctrl+Shift+P", "All commands"), ("Ctrl+Shift+Space", "Quick select")],
    [("Ctrl+Shift+T", "New tab"), ("Ctrl+PgUp/PgDn", "Switch tab")],
    [("Ctrl+Shift+R/D", "Split right/down"), ("Alt+Arrows", "Move between panes")],
    [("Ctrl+Shift+F", "Search scrollback"), ("Ctrl+Shift+↑/↓", "Jump between commands")],
    [("Ctrl+Shift+C/V", "Copy / paste"), ("Ctrl+=/-/0", "Zoom")],
    [("Ctrl+Shift+/", "Ask panel"), ("Ctrl+Shift+,", "Settings")],
];

const KEY_WIDTH: usize = 18;
const ACTION_WIDTH: usize = 19;

/// Terminal output (with colors from the theme's palette) for the list. It is
/// ordinary text: it scrolls away, and `clear` removes it.
pub fn text() -> String {
    let mut out = String::from("\x1b[1mShortcuts\x1b[0m\r\n");
    for [(key, action), (key2, action2)] in SHORTCUTS {
        out.push_str(&format!(
            "  \x1b[34m{key:<KEY_WIDTH$}\x1b[0m{action:<ACTION_WIDTH$}\x1b[34m{key2:<KEY_WIDTH$}\x1b[0m{action2}\r\n"
        ));
    }
    out.push_str("\r\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_fit_an_80_column_terminal_and_columns_never_touch() {
        for [(key, action), (key2, action2)] in SHORTCUTS {
            assert!(key.chars().count() < KEY_WIDTH, "{key}");
            assert!(key2.chars().count() < KEY_WIDTH, "{key2}");
            assert!(action.chars().count() < ACTION_WIDTH, "{action}");
            assert!(2 + KEY_WIDTH * 2 + ACTION_WIDTH + action2.chars().count() <= 80);
        }
    }
}
