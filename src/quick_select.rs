//! Quick select (Ctrl+Shift+Space): letter labels over the URLs, file paths,
//! git hashes and IP addresses on screen. Typing a label copies that text;
//! typing it in capitals pastes it at the prompt instead. Escape, any other
//! key, or new output cancels.

use gtk4::glib;
use gtk4::prelude::*;
use gtk4::{DrawingArea, EventControllerKey, Overlay, PropagationPhase};
use std::cell::RefCell;
use std::rc::Rc;
use vte4::prelude::*;
use vte4::{Format, Terminal};

/// Label letters, easiest to type first.
const LETTERS: &str = "asdfjklghqweruiopzxcvbnmty";

/// Something worth selecting, where it starts on screen.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Hit {
    text: String,
    /// Viewport row and column of its first cell.
    row: i64,
    col: i64,
}

struct Active {
    hits: Vec<(String, Hit)>,
    typed: String,
    area: DrawingArea,
    overlay: Overlay,
    keys: EventControllerKey,
    changed: Option<glib::SignalHandlerId>,
}

/// The pane showing labels, and their state.
type ActivePane = (glib::WeakRef<Terminal>, Rc<RefCell<Active>>);

thread_local! {
    static ACTIVE: RefCell<Option<ActivePane>> =
        const { RefCell::new(None) };
}

/// Show labels over the selectable text in `terminal`, or hide them if shown.
/// False when there is nothing to select.
pub fn toggle(terminal: &Terminal) -> bool {
    if cancel() {
        return true;
    }
    let Some(text) = terminal.text_format(Format::Text) else {
        return false;
    };
    let hits = find_hits(&text, terminal.column_count().max(1) as usize, width);
    if hits.is_empty() {
        return false;
    }
    let Some(overlay) = terminal.parent().and_downcast::<Overlay>() else {
        return false;
    };
    let labelled = label_hits(hits);

    let area = DrawingArea::new();
    area.add_css_class("quick-select");
    area.set_can_target(false);
    overlay.add_overlay(&area);

    let keys = EventControllerKey::new();
    keys.set_propagation_phase(PropagationPhase::Capture);
    keys.connect_key_pressed(|controller, key, _, _| {
        if let Some(terminal) = controller.widget().and_downcast::<Terminal>() {
            on_key(&terminal, key);
        }
        glib::Propagation::Stop
    });
    terminal.add_controller(keys.clone());

    // Labels would point at the wrong text once the screen changes.
    let changed = terminal.connect_contents_changed(|_| {
        cancel();
    });

    let active = Rc::new(RefCell::new(Active {
        hits: labelled,
        typed: String::new(),
        area: area.clone(),
        overlay,
        keys,
        changed: Some(changed),
    }));
    let draw_state = Rc::downgrade(&active);
    let weak = terminal.downgrade();
    area.set_draw_func(move |area, cr, _, _| {
        let (Some(state), Some(terminal)) = (draw_state.upgrade(), weak.upgrade()) else {
            return;
        };
        draw(&state.borrow(), &terminal, area, cr);
    });
    ACTIVE.with(|a| *a.borrow_mut() = Some((terminal.downgrade(), active)));
    terminal.grab_focus();
    true
}

/// Hide the labels. True if they were showing.
fn cancel() -> bool {
    let Some((weak, active)) = ACTIVE.with(|a| a.borrow_mut().take()) else {
        return false;
    };
    let mut active = active.borrow_mut();
    active.overlay.remove_overlay(&active.area);
    if let Some(terminal) = weak.upgrade() {
        terminal.remove_controller(&active.keys);
        if let Some(changed) = active.changed.take() {
            terminal.disconnect(changed);
        }
    }
    true
}

fn on_key(terminal: &Terminal, key: gtk4::gdk::Key) {
    use gtk4::gdk::Key;
    // Shift alone (for a capital) and other modifiers don't count as a key.
    if matches!(
        key,
        Key::Shift_L
            | Key::Shift_R
            | Key::Control_L
            | Key::Control_R
            | Key::Alt_L
            | Key::Alt_R
            | Key::Super_L
            | Key::Super_R
            | Key::Caps_Lock
            | Key::ISO_Level3_Shift
    ) {
        return;
    }
    let Some(ch) = key.to_unicode().filter(char::is_ascii_alphabetic) else {
        cancel();
        return;
    };
    let paste = ch.is_ascii_uppercase();
    let chosen = ACTIVE.with(|a| {
        let a = a.borrow();
        let (_, active) = a.as_ref()?;
        let mut active = active.borrow_mut();
        active.typed.push(ch.to_ascii_lowercase());
        let typed = active.typed.clone();
        let exact = active
            .hits
            .iter()
            .find(|(label, _)| *label == typed)
            .map(|(_, hit)| hit.text.clone());
        let any = active
            .hits
            .iter()
            .any(|(label, _)| label.starts_with(&typed));
        active.area.queue_draw();
        Some((exact, any))
    });
    match chosen {
        Some((Some(text), _)) => {
            cancel();
            if paste {
                crate::terminal_tab::feed_text(terminal, &format!("{} ", shell_word(&text)));
            } else {
                crate::terminal_tab::copy_to_clipboard(terminal, &text);
            }
        }
        Some((None, true)) => {}
        _ => {
            cancel();
        }
    }
}

/// Quote text for the shell if it needs it.
fn shell_word(text: &str) -> String {
    if text
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "/._-~:@%+=,".contains(c))
    {
        text.to_string()
    } else {
        format!("'{}'", text.replace('\'', r"'\''"))
    }
}

fn draw(active: &Active, terminal: &Terminal, area: &DrawingArea, cr: &gtk4::cairo::Context) {
    let Some(origin) = terminal.compute_point(area, &gtk4::graphene::Point::new(0.0, 0.0)) else {
        return;
    };
    let cell_w = terminal.char_width() as f64;
    let cell_h = terminal.char_height() as f64;
    // The badge takes the layer's CSS color (the theme's warning amber),
    // with dark letters on it.
    let badge = area.color();
    let ink = gtk4::gdk::RGBA::new(0.06, 0.06, 0.08, 1.0);
    cr.select_font_face(
        "monospace",
        gtk4::cairo::FontSlant::Normal,
        gtk4::cairo::FontWeight::Bold,
    );
    cr.set_font_size(cell_h * 0.72);
    for (label, hit) in &active.hits {
        let Some(rest) = label.strip_prefix(&active.typed) else {
            continue;
        };
        let x = f64::from(origin.x()) + hit.col as f64 * cell_w;
        let y = f64::from(origin.y()) + hit.row as f64 * cell_h;
        let width = cell_w * label.chars().count() as f64 + 4.0;
        cr.set_source_rgba(
            badge.red().into(),
            badge.green().into(),
            badge.blue().into(),
            0.95,
        );
        rounded(cr, x - 1.0, y + 1.0, width, cell_h - 2.0, 3.0);
        let _ = cr.fill();
        cr.set_source_rgba(ink.red().into(), ink.green().into(), ink.blue().into(), 1.0);
        cr.move_to(x + 1.0, y + cell_h * 0.78);
        // Letters already typed are dropped, so the badge shows what's left.
        let shown = format!("{}{}", " ".repeat(active.typed.len()), rest);
        let _ = cr.show_text(shown.trim_start());
    }
}

fn rounded(cr: &gtk4::cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    use std::f64::consts::PI;
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -PI / 2.0, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, PI / 2.0);
    cr.arc(x + r, y + h - r, r, PI / 2.0, PI);
    cr.arc(x + r, y + r, r, PI, 1.5 * PI);
    cr.close_path();
}

fn width(ch: char) -> usize {
    crate::terminal_tab::cell_width(ch)
}

/// Selectable text in the visible screen text (lines may be wider than
/// `columns`, wrapping onto the next rows).
fn find_hits(text: &str, columns: usize, width: impl Fn(char) -> usize) -> Vec<Hit> {
    let mut hits = Vec::new();
    let mut row = 0i64;
    let mut lines: Vec<&str> = text.split('\n').collect();
    if text.ends_with('\n') {
        lines.pop();
    }
    for line in lines {
        // Where each character lands, wrapping like the terminal does.
        let mut cells = Vec::new();
        let (mut r, mut c) = (0i64, 0usize);
        for ch in line.chars() {
            let w = width(ch);
            if c > 0 && c + w > columns {
                r += 1;
                c = 0;
            }
            cells.push((row + r, c as i64));
            c += w;
        }
        for (start, token) in tokens(line) {
            if is_selectable(token) {
                let (row, col) = cells[start];
                hits.push(Hit {
                    text: token.to_string(),
                    row,
                    col,
                });
            }
        }
        row += r + 1;
    }
    hits
}

/// Words separated by spaces, quotes and brackets, with trailing punctuation
/// dropped, and the char index each starts at.
fn tokens(line: &str) -> Vec<(usize, &str)> {
    let breaks = |c: char| c.is_whitespace() || "\"'`()[]{}<>|,;".contains(c);
    let mut out = Vec::new();
    let mut start: Option<(usize, usize)> = None;
    let chars: Vec<(usize, char)> = line.char_indices().collect();
    for (i, &(byte, ch)) in chars.iter().enumerate() {
        match (start, breaks(ch)) {
            (None, false) => start = Some((i, byte)),
            (Some((ci, b)), true) => {
                out.push((ci, &line[b..byte]));
                start = None;
            }
            _ => {}
        }
    }
    if let Some((ci, b)) = start {
        out.push((ci, &line[b..]));
    }
    out.into_iter()
        .map(|(i, t)| (i, t.trim_end_matches(['.', ':', '!', '?'])))
        .filter(|(_, t)| !t.is_empty())
        .collect()
}

fn is_selectable(token: &str) -> bool {
    is_url(token) || is_path(token) || is_hash(token) || is_ip(token)
}

fn is_url(t: &str) -> bool {
    match t.split_once("://") {
        Some((scheme, rest)) => {
            !scheme.is_empty()
                && scheme
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "+.-".contains(c))
                && rest.len() > 1
        }
        None => t.starts_with("www.") && t.len() > 6,
    }
}

fn is_path(t: &str) -> bool {
    if t.len() < 2 || !t.chars().any(|c| c.is_alphabetic()) {
        return false;
    }
    let rooted =
        t.starts_with('/') || t.starts_with("~/") || t.starts_with("./") || t.starts_with("../");
    // A relative path like src/app.rs (or src/app.rs:12): a slash inside, and
    // a file name with an extension at the end.
    let relative = t.contains('/')
        && !t.starts_with('-')
        && t.rsplit('/').next().is_some_and(|name| {
            let name = name.split(':').next().unwrap_or(name);
            name.rsplit_once('.')
                .is_some_and(|(stem, ext)| !stem.is_empty() && !ext.is_empty())
        });
    rooted || relative
}

fn is_hash(t: &str) -> bool {
    (7..=40).contains(&t.len())
        && t.chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        && t.chars().any(|c| c.is_ascii_digit())
        && t.chars().any(|c| c.is_ascii_alphabetic())
}

fn is_ip(t: &str) -> bool {
    let host = match t.rsplit_once(':') {
        Some((host, port)) if !port.is_empty() && port.chars().all(|c| c.is_ascii_digit()) => host,
        _ => t,
    };
    let parts: Vec<&str> = host.split('.').collect();
    parts.len() == 4
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.len() <= 3 && p.parse::<u8>().is_ok())
}

/// Give each distinct text a label; the ones nearest the bottom (most
/// recent) get the shortest, easiest labels. Repeats share a label.
fn label_hits(hits: Vec<Hit>) -> Vec<(String, Hit)> {
    let mut distinct: Vec<String> = Vec::new();
    for hit in hits.iter().rev() {
        if !distinct.contains(&hit.text) {
            distinct.push(hit.text.clone());
        }
    }
    let letters: Vec<char> = LETTERS.chars().collect();
    let labels: Vec<String> = if distinct.len() <= letters.len() {
        letters.iter().map(|c| c.to_string()).collect()
    } else {
        letters
            .iter()
            .flat_map(|a| letters.iter().map(move |b| format!("{a}{b}")))
            .collect()
    };
    hits.into_iter()
        .filter_map(|hit| {
            let index = distinct.iter().position(|t| *t == hit.text)?;
            Some((labels.get(index)?.clone(), hit))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(screen: &str) -> Vec<String> {
        find_hits(screen, 80, |_| 1)
            .into_iter()
            .map(|h| h.text)
            .collect()
    }

    #[test]
    fn finds_urls_paths_hashes_and_addresses() {
        let screen = "see https://example.com/a?b=1. or (www.rust-lang.org)\n\
                      error at src/app.rs:120:5 and /etc/hosts, ~/notes.txt\n\
                      commit 9d57580 Stream Ask replies\n\
                      ping 192.168.1.20:8080 then 1/2 and 3.14 and v1.14.0";
        assert_eq!(
            texts(screen),
            [
                "https://example.com/a?b=1",
                "www.rust-lang.org",
                "src/app.rs:120:5",
                "/etc/hosts",
                "~/notes.txt",
                "9d57580",
                "192.168.1.20:8080"
            ]
        );
    }

    #[test]
    fn ignores_plain_words_and_numbers() {
        assert!(texts("total 128\ndrwxr-xr-x 2 md md 4096 build\nfeedface 1234567").is_empty());
    }

    #[test]
    fn positions_follow_wrapping_and_wide_characters() {
        // "ab" + a 20-column line wraps at 10 columns.
        let hits = find_hits(
            "ab\n0123456789 /tmp/x",
            10,
            |c| if c == '界' { 2 } else { 1 },
        );
        assert_eq!((hits[0].row, hits[0].col), (2, 1));
        let hits = find_hits("界界 /etc", 80, |c| if c == '界' { 2 } else { 1 });
        assert_eq!((hits[0].row, hits[0].col), (0, 5));
    }

    #[test]
    fn newest_hits_get_single_letters_and_repeats_share_one() {
        let hits = find_hits("/a/x\n/b/y\n/a/x", 80, |_| 1);
        let labels: Vec<_> = label_hits(hits)
            .into_iter()
            .map(|(l, h)| (l, h.text))
            .collect();
        assert_eq!(
            labels,
            [
                ("a".into(), "/a/x".into()),
                ("s".into(), "/b/y".into()),
                ("a".into(), "/a/x".into())
            ] as [(String, String); 3]
        );
    }

    #[test]
    fn pasted_text_is_quoted_only_when_needed() {
        assert_eq!(shell_word("/etc/hosts"), "/etc/hosts");
        assert_eq!(shell_word("/tmp/my file"), "'/tmp/my file'");
        assert_eq!(shell_word("it's"), r"'it'\''s'");
    }
}
