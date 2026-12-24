//! Pasting, with a question first when the text could do more than it seems:
//! several lines, `sudo`, or characters that don't show.
//!
//! Every way to paste comes through here: the Paste action, VTE's own
//! Shift+Insert, the middle mouse button, and text dropped on a pane. The text
//! is read once, so what the question shows is exactly what gets pasted.

use crate::terminal_tab;
use gtk4::prelude::*;
use gtk4::{gdk, gio, EventControllerKey, GestureClick};
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;
use vte4::prelude::*;
use vte4::Terminal;

/// Most lines, and characters of each, shown in the question.
const PREVIEW_LINES: usize = 10;
const PREVIEW_COLUMNS: usize = 90;
/// Commands that run something as another user.
const ELEVATING: [&str; 3] = ["sudo", "doas", "pkexec"];

type PaneCount = Rc<dyn Fn(&Terminal) -> usize>;

thread_local! {
    static CONFIRM: Cell<bool> = const { Cell::new(true) };
    /// How many panes get what is pasted in this one (more than 1 while its
    /// tab broadcasts).
    static PANES: RefCell<Option<PaneCount>> = const { RefCell::new(None) };
    /// Panes whose user chose not to be asked again.
    static TRUSTED: RefCell<HashSet<usize>> = RefCell::new(HashSet::new());
}

/// Follow the "Ask before risky pastes" setting from now on.
pub fn set_confirm(confirm: bool) {
    CONFIRM.set(confirm);
}

pub fn set_pane_counter(count: impl Fn(&Terminal) -> usize + 'static) {
    PANES.with(|panes| *panes.borrow_mut() = Some(Rc::new(count)));
}

fn pane_count(terminal: &Terminal) -> usize {
    let count = PANES.with(|panes| panes.borrow().clone());
    count.map_or(1, |count| count(terminal)).max(1)
}

fn key(terminal: &Terminal) -> usize {
    terminal.as_ptr() as usize
}

/// How many panes have a remembered choice (for leak tests).
#[cfg(test)]
pub fn trusted_count() -> usize {
    TRUSTED.with(|trusted| trusted.borrow().len())
}

/// Take over the ways VTE pastes on its own.
pub fn install(terminal: &Terminal) {
    // Ctrl+Shift+Insert, and anything else that asks VTE to paste.
    terminal.connect_paste_clipboard(|terminal| {
        terminal.stop_signal_emission_by_name("paste-clipboard");
        paste_from(terminal, &terminal.clipboard());
    });

    // Shift+Insert pastes the selected text, which VTE does without a signal.
    let keys = EventControllerKey::new();
    keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
    keys.connect_key_pressed(|keys, key, _, modifiers| {
        use gdk::ModifierType;
        let held = modifiers
            & (ModifierType::SHIFT_MASK | ModifierType::CONTROL_MASK | ModifierType::ALT_MASK);
        let insert = matches!(key, gdk::Key::Insert | gdk::Key::KP_Insert);
        match keys.widget().and_downcast::<Terminal>() {
            Some(terminal) if insert && held == ModifierType::SHIFT_MASK => {
                paste_from(&terminal, &terminal.primary_clipboard());
                gtk4::glib::Propagation::Stop
            }
            _ => gtk4::glib::Propagation::Proceed,
        }
    });
    terminal.add_controller(keys);

    let middle = GestureClick::new();
    middle.set_button(gdk::BUTTON_MIDDLE);
    middle.set_propagation_phase(gtk4::PropagationPhase::Capture);
    middle.connect_pressed(|gesture, _, _, _| {
        let Some(terminal) = gesture.widget().and_downcast::<Terminal>() else {
            return;
        };
        // Full-screen programs may handle the mouse themselves.
        if terminal_tab::on_alt_screen(&terminal) && pane_count(&terminal) == 1 {
            return;
        }
        if !terminal.settings().is_gtk_enable_primary_paste() {
            return;
        }
        gesture.set_state(gtk4::EventSequenceState::Claimed);
        terminal.grab_focus();
        paste_from(&terminal, &terminal.primary_clipboard());
    });
    terminal.add_controller(middle);

    terminal.connect_destroy(|terminal| {
        TRUSTED.with(|trusted| trusted.borrow_mut().remove(&key(terminal)));
    });
}

/// Paste the clipboard.
pub fn paste_clipboard(terminal: &Terminal) {
    paste_from(terminal, &terminal.clipboard());
}

fn paste_from(terminal: &Terminal, clipboard: &gdk::Clipboard) {
    let weak = terminal.downgrade();
    clipboard.read_text_async(None::<&gio::Cancellable>, move |text| {
        if let (Some(terminal), Ok(Some(text))) = (weak.upgrade(), text) {
            paste_text(&terminal, &text);
        }
    });
}

/// Paste `text`, asking first when it looks risky.
pub fn paste_text(terminal: &Terminal, text: &str) {
    if text.is_empty() {
        return;
    }
    let panes = pane_count(terminal);
    // Trusting one pane says nothing about sending to several.
    let trusted = panes == 1 && TRUSTED.with(|trusted| trusted.borrow().contains(&key(terminal)));
    // A full-screen program such as vim takes a paste as text, not commands.
    let as_text = panes == 1 && terminal_tab::on_alt_screen(terminal);
    let risk = Risk::of(text);
    if !CONFIRM.get() || trusted || as_text || !risk.any() {
        terminal.paste_text(text);
        return;
    }
    let mut buttons = vec!["Cancel", "Paste"];
    if panes == 1 {
        buttons.push("Paste, Don't Ask Again in This Pane");
    }
    let dialog = gtk4::AlertDialog::builder()
        .message(risk.question(text, panes))
        .detail(preview(text))
        .buttons(buttons)
        .cancel_button(0)
        .default_button(1)
        .modal(true)
        .build();
    let window = terminal.root().and_downcast::<gtk4::Window>();
    let weak = terminal.downgrade();
    let text = text.to_string();
    dialog.choose(window.as_ref(), None::<&gio::Cancellable>, move |choice| {
        let Some(terminal) = weak.upgrade() else {
            return;
        };
        let choice = choice.unwrap_or(0);
        if choice == 2 {
            TRUSTED.with(|trusted| trusted.borrow_mut().insert(key(&terminal)));
        }
        if choice != 0 {
            terminal.paste_text(&text);
        }
        terminal.grab_focus();
    });
}

/// What makes a paste worth a look.
#[derive(Debug, PartialEq)]
struct Risk {
    lines: usize,
    elevating: Option<&'static str>,
    hidden: bool,
}

impl Risk {
    fn of(text: &str) -> Self {
        let words = |word: &str| {
            text.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '-' || c == '.'))
                .any(|part| part == word)
        };
        Self {
            // The line break a copied line often ends with doesn't count.
            lines: with_newlines(text).trim_end().lines().count().max(1),
            elevating: ELEVATING.into_iter().find(|word| words(word)),
            hidden: text.chars().any(is_hidden),
        }
    }

    fn any(&self) -> bool {
        self.lines > 1 || self.elevating.is_some() || self.hidden
    }

    fn question(&self, text: &str, panes: usize) -> String {
        let what = if self.lines > 1 {
            format!("Paste {} lines", self.lines)
        } else {
            let count = text.trim_end().chars().count();
            format!("Paste {count} characters")
        };
        let to = if panes > 1 {
            format!(" to {panes} panes")
        } else {
            String::new()
        };
        let mut notes = Vec::new();
        if let Some(word) = self.elevating {
            notes.push(format!("{word} in it"));
        }
        if self.hidden {
            notes.push("hidden characters".to_string());
        }
        let with = if notes.is_empty() {
            String::new()
        } else {
            format!(" with {}", notes.join(" and "))
        };
        format!("{what}{with}{to}?")
    }
}

/// Control characters, and the ones that reorder or hide text. Joiners stay
/// out: Persian, Indic scripts and emoji need them.
fn is_hidden(c: char) -> bool {
    (c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
        || matches!(c, '\u{200b}' | '\u{202a}'..='\u{202e}' | '\u{2060}' | '\u{2066}'..='\u{2069}' | '\u{feff}')
}

/// Every kind of line break as `\n`: a terminal takes a bare `\r` as Enter.
fn with_newlines(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

/// The start of the text, with hidden characters written out.
fn preview(text: &str) -> String {
    let text = with_newlines(text);
    let lines: Vec<&str> = text.trim_end().lines().collect();
    let mut out: Vec<String> = lines
        .iter()
        .take(PREVIEW_LINES)
        .map(|line| {
            let mut shown = String::new();
            for (n, c) in line.chars().enumerate() {
                if n == PREVIEW_COLUMNS {
                    shown.push('…');
                    break;
                }
                if is_hidden(c) {
                    shown.push_str(&format!("⟨U+{:04X}⟩", c as u32));
                } else {
                    shown.push(c);
                }
            }
            shown
        })
        .collect();
    match lines.len().saturating_sub(PREVIEW_LINES) {
        0 => {}
        1 => out.push("… and 1 more line".into()),
        more => out.push(format!("… and {more} more lines")),
    }
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_text_needs_no_question() {
        for text in [
            "ls -la",
            "ls -la\n",
            "https://example.com/a?b=c",
            "سلام می\u{200c}خواهم",
            "a\tb",
            "/etc/sudoers.d/x",
            "visudo",
            "👩\u{200d}💻",
        ] {
            assert!(!Risk::of(text).any(), "{text:?}");
        }
    }

    #[test]
    fn lines_sudo_and_hidden_characters_ask() {
        assert_eq!(Risk::of("a\nb\n").lines, 2);
        assert_eq!(Risk::of("a\r\nb").lines, 2);
        assert_eq!(Risk::of("ls\rrm -rf x\r").lines, 2);
        assert_eq!(preview("a\rb\r"), "a\nb");
        assert!(!Risk::of("ls\r").any());
        assert_eq!(Risk::of("echo hi; sudo rm x").elevating, Some("sudo"));
        assert_eq!(Risk::of("x=$(doas id)").elevating, Some("doas"));
        assert!(Risk::of("ls\u{1b}[201~").hidden);
        assert!(Risk::of("ls \u{202e}txt").hidden);
    }

    #[test]
    fn the_question_says_what_and_where() {
        let ask = |text: &str, panes| Risk::of(text).question(text, panes);
        assert_eq!(ask("a\nb", 1), "Paste 2 lines?");
        assert_eq!(
            ask("a\nsudo b", 3),
            "Paste 2 lines with sudo in it to 3 panes?"
        );
        assert_eq!(
            ask("ls\u{1b}", 1),
            "Paste 3 characters with hidden characters?"
        );
    }

    #[test]
    fn the_preview_shows_hidden_characters_and_is_short() {
        assert_eq!(preview("ls\u{1b}[0m\n"), "ls⟨U+001B⟩[0m");
        let long = "x".repeat(200) + "\n" + &"y\n".repeat(20);
        let shown = preview(&long);
        assert_eq!(shown.lines().count(), PREVIEW_LINES + 1);
        assert!(shown.ends_with("… and 11 more lines"));
        assert!(shown.lines().next().unwrap().ends_with('…'));
    }
}
