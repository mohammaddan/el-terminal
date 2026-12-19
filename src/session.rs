//! Session restore: the tabs, splits and pane directories of the last window.
//!
//! El-Terminal runs one process per window. Every window saves its layout when
//! it closes, so the last window closed wins, like a browser. Only a window
//! started while no other El-Terminal is running restores it; otherwise every
//! new window would reopen the same tabs.

use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};

const SESSION_VERSION: u32 = 1;

/// Limits applied to a loaded file, so a corrupt or hand-edited one cannot
/// open hundreds of shells.
const MAX_TABS: usize = 32;
const MAX_PANES_PER_TAB: usize = 16;
const MAX_DEPTH: usize = 8;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Session {
    pub version: u32,
    /// Index into `tabs` of the tab that was showing.
    pub active_tab: usize,
    pub tabs: Vec<TabLayout>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TabLayout {
    /// Index of the focused pane, counting panes left to right / top to bottom.
    pub focused_pane: usize,
    pub root: Node,
    /// A name the user gave the tab, shown instead of the terminal's title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SplitDirection {
    /// Side by side (a GTK horizontal Paned).
    Horizontal,
    /// Stacked (a GTK vertical Paned).
    Vertical,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Node {
    Pane {
        /// Directory the shell was in, when the terminal reported one (OSC 7).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<String>,
    },
    Split {
        direction: SplitDirection,
        /// Divider position as a fraction of the split's size.
        ratio: f64,
        start: Box<Node>,
        end: Box<Node>,
    },
}

impl Node {
    pub fn pane_count(&self) -> usize {
        match self {
            Node::Pane { .. } => 1,
            Node::Split { start, end, .. } => start.pane_count() + end.pane_count(),
        }
    }

    fn depth(&self) -> usize {
        match self {
            Node::Pane { .. } => 1,
            Node::Split { start, end, .. } => 1 + start.depth().max(end.depth()),
        }
    }

    /// Drop directories that no longer exist (the shell then starts in the
    /// default directory) and keep ratios in a usable range.
    fn sanitize(&mut self) {
        match self {
            Node::Pane { cwd } => {
                if cwd.as_deref().is_some_and(|dir| !Path::new(dir).is_dir()) {
                    *cwd = None;
                }
            }
            Node::Split {
                ratio, start, end, ..
            } => {
                *ratio = if ratio.is_finite() {
                    ratio.clamp(0.1, 0.9)
                } else {
                    0.5
                };
                start.sanitize();
                end.sanitize();
            }
        }
    }
}

impl Session {
    /// Validate a loaded session. `None` when there is nothing usable.
    fn sanitized(mut self) -> Option<Self> {
        if self.version != SESSION_VERSION {
            return None;
        }
        self.tabs.retain(|tab| {
            tab.root.pane_count() <= MAX_PANES_PER_TAB && tab.root.depth() <= MAX_DEPTH
        });
        self.tabs.truncate(MAX_TABS);
        if self.tabs.is_empty() {
            return None;
        }
        for tab in &mut self.tabs {
            tab.root.sanitize();
            if tab.focused_pane >= tab.root.pane_count() {
                tab.focused_pane = 0;
            }
        }
        if self.active_tab >= self.tabs.len() {
            self.active_tab = 0;
        }
        Some(self)
    }

    pub fn new(active_tab: usize, tabs: Vec<TabLayout>) -> Self {
        Self {
            version: SESSION_VERSION,
            active_tab,
            tabs,
        }
    }
}

fn config_dir() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("el-terminal")
}

fn session_path() -> PathBuf {
    config_dir().join("session.json")
}

pub fn load() -> Option<Session> {
    let raw = fs::read_to_string(session_path()).ok()?;
    parse(&raw)
}

fn parse(raw: &str) -> Option<Session> {
    serde_json::from_str::<Session>(raw).ok()?.sanitized()
}

/// Write atomically (temp file + rename) so a crash never leaves half a file.
pub fn save(session: &Session) -> Result<(), String> {
    let dir = config_dir();
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let json = serde_json::to_string_pretty(session).map_err(|e| e.to_string())?;
    let tmp = dir.join(format!("session.json.{}.tmp", std::process::id()));
    {
        let mut file = File::create(&tmp).map_err(|e| e.to_string())?;
        file.write_all(json.as_bytes()).map_err(|e| e.to_string())?;
        file.sync_all().map_err(|e| e.to_string())?;
    }
    fs::rename(&tmp, session_path()).map_err(|e| e.to_string())
}

/// Forget the saved session (restore was turned off).
pub fn clear() {
    let _ = fs::remove_file(session_path());
}

/// Held for the life of the window. Every running El-Terminal holds a shared
/// lock on one file, so a new process can tell whether it is the only one.
pub struct InstanceLock {
    _file: File,
}

/// Take this process's lock. Returns `true` as the second value when no other
/// El-Terminal window is running, i.e. this window may restore the session.
pub fn acquire_instance_lock() -> (Option<InstanceLock>, bool) {
    let dir = config_dir();
    if fs::create_dir_all(&dir).is_err() {
        return (None, false);
    }
    let Ok(file) = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("instances.lock"))
    else {
        return (None, false);
    };
    let fd = file.as_raw_fd();
    // An exclusive lock only succeeds when no other window holds the shared one.
    let alone = unsafe { libc::flock(fd, libc::LOCK_EX | libc::LOCK_NB) } == 0;
    // Downgrade (or take) the shared lock so later windows see this one.
    if unsafe { libc::flock(fd, libc::LOCK_SH | libc::LOCK_NB) } != 0 {
        return (None, alone);
    }
    (Some(InstanceLock { _file: file }), alone)
}

/// Local directory from a VTE `current-directory-uri` (OSC 7, `file://host/path`).
///
/// `None` for another host (a shell inside `ssh` reports the remote cwd) or
/// anything that is not a `file://` URI.
pub fn local_dir_from_uri(uri: &str, local_host: &str) -> Option<String> {
    let rest = uri.strip_prefix("file://")?;
    let (host, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => return None,
    };
    let host_ok = host.is_empty()
        || host.eq_ignore_ascii_case("localhost")
        || host.eq_ignore_ascii_case(local_host);
    if !host_ok {
        return None;
    }
    let decoded = percent_decode(path)?;
    if decoded.is_empty() {
        return None;
    }
    Some(decoded)
}

fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = text.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pane(cwd: Option<&str>) -> Node {
        Node::Pane {
            cwd: cwd.map(str::to_string),
        }
    }

    fn split(direction: SplitDirection, ratio: f64, start: Node, end: Node) -> Node {
        Node::Split {
            direction,
            ratio,
            start: Box::new(start),
            end: Box::new(end),
        }
    }

    #[test]
    fn round_trips_through_json() {
        let tmp = std::env::temp_dir();
        let tmp = tmp.to_str().unwrap();
        let session = Session::new(
            1,
            vec![
                TabLayout {
                    focused_pane: 0,
                    root: pane(Some(tmp)),
                    title: Some("logs".into()),
                },
                TabLayout {
                    focused_pane: 1,
                    root: split(
                        SplitDirection::Horizontal,
                        0.3,
                        pane(None),
                        split(SplitDirection::Vertical, 0.5, pane(Some(tmp)), pane(None)),
                    ),
                    title: None,
                },
            ],
        );
        let json = serde_json::to_string(&session).unwrap();
        assert_eq!(parse(&json), Some(session));
    }

    #[test]
    fn sanitizing_fixes_bad_values_and_missing_dirs() {
        let json = r#"{
            "version": 1, "active_tab": 9,
            "tabs": [{ "focused_pane": 7, "root": {
                "type": "split", "direction": "vertical", "ratio": 5.0,
                "start": { "type": "pane", "cwd": "/no/such/dir/el-terminal-test" },
                "end": { "type": "pane" } } }]
        }"#;
        let session = parse(json).unwrap();
        assert_eq!(session.active_tab, 0);
        assert_eq!(session.tabs[0].focused_pane, 0);
        assert_eq!(
            session.tabs[0].root,
            split(SplitDirection::Vertical, 0.9, pane(None), pane(None))
        );
    }

    #[test]
    fn rejects_unknown_versions_empty_sessions_and_garbage() {
        assert!(parse(r#"{"version":2,"active_tab":0,"tabs":[{"focused_pane":0,"root":{"type":"pane"}}]}"#).is_none());
        assert!(parse(r#"{"version":1,"active_tab":0,"tabs":[]}"#).is_none());
        assert!(parse("not json").is_none());
    }

    #[test]
    fn drops_oversized_tabs() {
        let mut big = pane(None);
        for _ in 0..MAX_PANES_PER_TAB {
            big = split(SplitDirection::Horizontal, 0.5, big, pane(None));
        }
        let session = Session::new(
            0,
            vec![
                TabLayout {
                    focused_pane: 0,
                    root: big,
                    title: None,
                },
                TabLayout {
                    focused_pane: 0,
                    root: pane(None),
                    title: None,
                },
            ],
        );
        let json = serde_json::to_string(&session).unwrap();
        let loaded = parse(&json).unwrap();
        assert_eq!(loaded.tabs.len(), 1);
        assert_eq!(loaded.tabs[0].root, pane(None));
    }

    #[test]
    fn local_dir_from_uri_accepts_local_hosts_only() {
        assert_eq!(
            local_dir_from_uri("file:///home/me/My%20Code", "box"),
            Some("/home/me/My Code".into())
        );
        assert_eq!(
            local_dir_from_uri("file://box/srv/app", "box"),
            Some("/srv/app".into())
        );
        assert_eq!(
            local_dir_from_uri("file://localhost/tmp", "box"),
            Some("/tmp".into())
        );
        assert_eq!(local_dir_from_uri("file://remote/srv", "box"), None);
        assert_eq!(local_dir_from_uri("https://example.com/", "box"), None);
        assert_eq!(local_dir_from_uri("file:///bad%zz", "box"), None);
    }
}
