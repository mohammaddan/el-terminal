//! Crash reports, without telemetry.
//!
//! A panic writes a report file before the process dies (a panic inside a GTK
//! callback aborts at once, so there's no later chance). The next start
//! mentions it, and Menu → Report a Bug opens a pre-filled GitHub issue the
//! user reads and submits themselves. Nothing leaves the machine on its own.
//!
//! A report goes `crash-<time>.new.txt` (written) → `crash-<time>.txt`
//! (mentioned at start) → `crash-<time>.reported.txt` (put in an issue).

use std::fmt::Write as _;
use std::fs;
use std::panic::PanicHookInfo;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

const ISSUES_URL: &str = "https://github.com/mohammaddan/el-terminal/issues/new";
/// Reports kept on disk; older ones are removed.
const KEEP_REPORTS: usize = 5;
/// Report text put in an issue link. Browsers and GitHub cope with links of
/// about 8 KB, and encoding can triple the size.
const MAX_REPORT_IN_LINK: usize = 2400;
const BACKTRACE_LINES: usize = 80;

/// Version and system details, gathered at start: the panic hook can't safely
/// ask GTK anything.
static ABOUT: OnceLock<String> = OnceLock::new();
/// This run's report. A panic in a GTK callback is followed by a second one
/// ("panic in a function that cannot unwind"); that one is added to the
/// first report instead of replacing it.
static WRITTEN: OnceLock<PathBuf> = OnceLock::new();

extern "C" {
    fn vte_get_major_version() -> u32;
    fn vte_get_minor_version() -> u32;
    fn vte_get_micro_version() -> u32;
}

/// Write a report whenever anything panics. Call first thing in `main`.
pub fn install() {
    let _ = ABOUT.set(about());
    let print = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        print(info);
        if let Some(first) = WRITTEN.get() {
            let line = format!("\nThen: {}{}\n", message(info), location(info));
            let _ = fs::OpenOptions::new()
                .append(true)
                .open(first)
                .and_then(|mut file| {
                    std::io::Write::write_all(&mut file, redact(&line).as_bytes())
                });
            return;
        }
        if let Some(dir) = crash_dir() {
            if let Some(path) = save(&dir, &report(info)) {
                eprintln!("el-terminal: crash report saved to {}", path.display());
                let _ = WRITTEN.set(path);
            }
        }
    }));
}

/// Folder holding the reports.
pub fn crash_dir() -> Option<PathBuf> {
    dirs::state_dir()
        .or_else(dirs::config_dir)
        .map(|dir| dir.join("el-terminal").join("crashes"))
}

/// Reports not yet mentioned: marks them mentioned and returns the newest,
/// for a notice at start.
pub fn take_new(dir: &Path) -> Option<PathBuf> {
    let mut newest = None;
    for path in reports(dir) {
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if let Some(stem) = name.strip_suffix(".new.txt") {
            let seen = dir.join(format!("{stem}.txt"));
            if fs::rename(&path, &seen).is_ok() {
                newest = Some(seen);
            }
        }
    }
    newest
}

/// The newest report not yet put in an issue.
fn unreported(dir: &Path) -> Option<PathBuf> {
    reports(dir)
        .into_iter()
        .rev()
        .find(|p| !p.to_string_lossy().ends_with(".reported.txt"))
}

/// Link to a new GitHub issue with the system details and, if there is one
/// not yet reported, the latest crash report (marked reported).
pub fn issue_link() -> String {
    let about = ABOUT.get().cloned().unwrap_or_else(about);
    let crash = crash_dir().and_then(|dir| {
        let path = unreported(&dir)?;
        let text = fs::read_to_string(&path).ok()?;
        if let Some(stem) = path
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.strip_suffix(".new.txt").or(n.strip_suffix(".txt")))
        {
            let _ = fs::rename(&path, dir.join(format!("{stem}.reported.txt")));
        }
        Some((text, path))
    });
    let (title, body) = issue_text(
        &about,
        crash.as_ref().map(|(t, p)| (t.as_str(), p.as_path())),
    );
    format!(
        "{ISSUES_URL}?title={}&body={}",
        percent_encode(&title),
        percent_encode(&body)
    )
}

fn issue_text(about: &str, crash: Option<(&str, &Path)>) -> (String, String) {
    let mut body = String::from(
        "**What happened?**\n\n\n**What did you expect?**\n\n\n**Steps to reproduce**\n1. \n\n",
    );
    let _ = write!(body, "**System**\n```\n{about}```\n");
    let title = match crash {
        Some((report, path)) => {
            let panic = report
                .lines()
                .find_map(|l| l.strip_prefix("Panic: "))
                .unwrap_or("crash");
            let cut = cut_at(report, MAX_REPORT_IN_LINK);
            let _ = write!(body, "\n**Crash report**\n```\n{cut}");
            if cut.len() < report.len() {
                let _ = write!(
                    body,
                    "\n… (cut here; please attach the full report: {})",
                    redact(&path.display().to_string())
                );
            }
            body.push_str("\n```\n");
            format!("Crash: {}", cut_at(panic, 100))
        }
        None => String::new(),
    };
    (title, body)
}

/// The report for a panic.
fn report(info: &PanicHookInfo) -> String {
    let thread = std::thread::current()
        .name()
        .unwrap_or("unnamed")
        .to_string();
    let backtrace = std::backtrace::Backtrace::force_capture().to_string();
    let about = ABOUT.get().map(String::as_str).unwrap_or("");

    let mut text = String::from("El-Terminal crashed.\n\n");
    text.push_str(about);
    let _ = writeln!(text, "Thread: {thread}");
    let _ = writeln!(text, "Panic: {}{}", message(info), location(info));
    text.push_str("\nBacktrace:\n");
    for line in backtrace.lines().take(BACKTRACE_LINES) {
        text.push_str(line);
        text.push('\n');
    }
    redact(&text)
}

fn message(info: &PanicHookInfo) -> String {
    info.payload()
        .downcast_ref::<&str>()
        .map(|s| s.to_string())
        .or_else(|| info.payload().downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "(no message)".to_string())
        .trim()
        .to_string()
}

fn location(info: &PanicHookInfo) -> String {
    info.location()
        .map(|l| format!(" at {}:{}:{}", l.file(), l.line(), l.column()))
        .unwrap_or_default()
}

/// Save a report and remove the oldest beyond [`KEEP_REPORTS`].
fn save(dir: &Path, report: &str) -> Option<PathBuf> {
    fs::create_dir_all(dir).ok()?;
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let path = dir.join(format!("crash-{secs}-{}.new.txt", std::process::id()));
    fs::write(&path, report).ok()?;
    let all = reports(dir);
    for old in all.iter().take(all.len().saturating_sub(KEEP_REPORTS)) {
        let _ = fs::remove_file(old);
    }
    Some(path)
}

/// Report files, oldest first.
fn reports(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut found: Vec<(u64, PathBuf)> = entries
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter_map(|path| {
            let name = path.file_name()?.to_str()?;
            let rest = name.strip_prefix("crash-")?;
            if !rest.ends_with(".txt") {
                return None;
            }
            let secs = rest.split(['-', '.']).next()?.parse().ok()?;
            Some((secs, path))
        })
        .collect();
    found.sort();
    found.into_iter().map(|(_, path)| path).collect()
}

/// Version and system details, one per line.
fn about() -> String {
    let os = fs::read_to_string("/etc/os-release")
        .ok()
        .and_then(|text| {
            text.lines()
                .find_map(|l| l.strip_prefix("PRETTY_NAME="))
                .map(|v| v.trim_matches('"').to_string())
        })
        .unwrap_or_else(|| "unknown".into());
    let display = if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        "Wayland"
    } else if std::env::var_os("DISPLAY").is_some() {
        "X11"
    } else {
        "unknown"
    };
    let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_else(|_| "unknown".into());
    let (vte_major, vte_minor, vte_micro) = unsafe {
        (
            vte_get_major_version(),
            vte_get_minor_version(),
            vte_get_micro_version(),
        )
    };
    format!(
        "Version: {}\nSystem: {os}\nDisplay: {display} ({desktop})\nGTK: {}.{}.{}\nVTE: {vte_major}.{vte_minor}.{vte_micro}\n",
        env!("CARGO_PKG_VERSION"),
        gtk4::major_version(),
        gtk4::minor_version(),
        gtk4::micro_version(),
    )
}

/// Replace the home folder (which names the user) with `~`.
pub fn redact(text: &str) -> String {
    match dirs::home_dir() {
        Some(home) if home.as_os_str().len() > 1 => {
            text.replace(home.to_string_lossy().as_ref(), "~")
        }
        _ => text.to_string(),
    }
}

/// At most `max` bytes of `text`, cut at a character boundary.
fn cut_at(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

fn percent_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 3);
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) {
            out.push(byte as char);
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

/// Crash on purpose at start, to check reports: debug builds only.
pub fn maybe_crash_for_test() {
    if cfg!(debug_assertions) && std::env::var_os("EL_TERMINAL_TEST_CRASH").is_some() {
        panic!("test crash (EL_TERMINAL_TEST_CRASH is set)");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "el-terminal-crash-test-{name}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn reports_move_from_new_to_seen_and_old_ones_are_removed() {
        let dir = temp_dir("lifecycle");
        fs::create_dir_all(&dir).unwrap();
        for secs in [100, 200, 300, 400, 500, 600] {
            fs::write(dir.join(format!("crash-{secs}-1.txt")), "old").unwrap();
        }
        let saved = save(&dir, "Panic: boom\n").unwrap();
        let names: Vec<String> = reports(&dir)
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names.len(), KEEP_REPORTS);
        assert!(!names.contains(&"crash-100-1.txt".to_string()));
        assert!(saved.to_string_lossy().ends_with(".new.txt"));

        let seen = take_new(&dir).unwrap();
        assert!(seen.exists() && !saved.exists());
        assert!(take_new(&dir).is_none(), "a report is mentioned once");
        assert_eq!(unreported(&dir).unwrap(), seen);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_issue_carries_the_report_and_names_the_panic() {
        let report = "El-Terminal crashed.\n\nPanic: index out of bounds at src/x.rs:1:2\n";
        let (title, body) = issue_text("Version: 1\n", Some((report, Path::new("/r.txt"))));
        assert_eq!(title, "Crash: index out of bounds at src/x.rs:1:2");
        assert!(body.contains("Version: 1"));
        assert!(body.contains(report));
        assert!(!body.contains("cut here"));
    }

    #[test]
    fn a_long_report_is_cut_to_keep_the_link_short() {
        let report = format!("Panic: boom\n{}", "é frame\n".repeat(2000));
        let (title, body) = issue_text("Version: 1\n", Some((&report, Path::new("/r.txt"))));
        let link = format!("{}{}", percent_encode(&title), percent_encode(&body));
        assert!(body.contains("cut here"));
        assert!(link.len() < 8000, "link is {} bytes", link.len());
    }

    #[test]
    fn without_a_crash_the_issue_is_a_plain_template() {
        let (title, body) = issue_text("Version: 1\n", None);
        assert!(title.is_empty());
        assert!(body.contains("Steps to reproduce") && !body.contains("Crash report"));
    }

    #[test]
    fn links_encode_everything_but_plain_characters() {
        assert_eq!(percent_encode("a b&c=d\n~é"), "a%20b%26c%3Dd%0A~%C3%A9");
    }

    #[test]
    fn the_home_folder_is_hidden() {
        if let Some(home) = dirs::home_dir() {
            let text = format!("at {}/src/x.rs", home.display());
            assert_eq!(redact(&text), "at ~/src/x.rs");
        }
    }
}
