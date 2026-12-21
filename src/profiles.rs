//! Launch profiles: a named folder and command, opened in a new tab from the
//! command palette or the menu. Edited in Settings → Profiles.

use crate::session::{Node, SplitDirection};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

const MAX_PROFILES: usize = 50;
/// Panes a profile may open, like a restored tab.
const MAX_PANES: usize = 8;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
    #[serde(default)]
    pub name: String,
    /// Folder to start in; empty for the usual one. `~` is your home folder.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub folder: String,
    /// Typed at the prompt when the tab opens; empty for just a shell.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub command: String,
    /// More panes, split off the first one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub panes: Vec<ExtraPane>,
    /// How the panes are arranged when there is more than one.
    #[serde(default, skip_serializing_if = "Arrangement::is_default")]
    pub arrangement: Arrangement,
    /// Accelerator that opens it (`<Control><Alt>1`); empty for none.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub shortcut: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtraPane {
    /// Empty for the profile's own folder.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub folder: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub command: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Arrangement {
    #[default]
    SideBySide,
    Stacked,
    /// Two rows.
    Grid,
}

impl Arrangement {
    pub const ALL: [Arrangement; 3] = [
        Arrangement::SideBySide,
        Arrangement::Stacked,
        Arrangement::Grid,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Arrangement::SideBySide => "Side by side",
            Arrangement::Stacked => "Stacked",
            Arrangement::Grid => "Grid (two rows)",
        }
    }

    fn is_default(&self) -> bool {
        *self == Arrangement::default()
    }
}

/// One pane to open: where, and what to type in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaneStart {
    pub directory: Option<PathBuf>,
    pub command: String,
}

impl Profile {
    /// Every pane, the profile's own first, in layout order.
    pub fn pane_starts(&self) -> Vec<PaneStart> {
        let home = dirs::home_dir();
        let own = expand(&self.folder, home.as_deref());
        std::iter::once(PaneStart {
            directory: own.clone(),
            command: self.command.clone(),
        })
        .chain(self.panes.iter().map(|pane| PaneStart {
            directory: expand(&pane.folder, home.as_deref()).or_else(|| own.clone()),
            command: pane.command.clone(),
        }))
        .collect()
    }

    /// The split tree for `cwds`, one per pane, in layout order.
    pub fn layout(&self, cwds: Vec<Option<String>>) -> Node {
        let mut cwds = cwds.into_iter();
        let count = cwds.len().max(1);
        match self.arrangement {
            _ if count <= 2 && self.arrangement == Arrangement::Grid => {
                row(&mut cwds, count, SplitDirection::Horizontal)
            }
            Arrangement::SideBySide => row(&mut cwds, count, SplitDirection::Horizontal),
            Arrangement::Stacked => row(&mut cwds, count, SplitDirection::Vertical),
            Arrangement::Grid => {
                let top = count.div_ceil(2);
                Node::Split {
                    direction: SplitDirection::Vertical,
                    ratio: 0.5,
                    start: Box::new(row(&mut cwds, top, SplitDirection::Horizontal)),
                    end: Box::new(row(&mut cwds, count - top, SplitDirection::Horizontal)),
                }
            }
        }
    }
}

/// `count` panes one after another, all the same size.
fn row(
    cwds: &mut impl Iterator<Item = Option<String>>,
    count: usize,
    direction: SplitDirection,
) -> Node {
    let pane = Node::Pane {
        cwd: cwds.next().flatten(),
        output: None,
    };
    if count <= 1 {
        return pane;
    }
    Node::Split {
        direction,
        ratio: 1.0 / count as f64,
        start: Box::new(pane),
        end: Box::new(row(cwds, count - 1, direction)),
    }
}

impl Profile {
    /// The folder as an absolute path, or `None` when none is set.
    pub fn directory(&self) -> Option<PathBuf> {
        expand(&self.folder, dirs::home_dir().as_deref())
    }
}

/// `~`, `~/x`, and paths relative to the home folder.
fn expand(folder: &str, home: Option<&Path>) -> Option<PathBuf> {
    let folder = folder.trim();
    if folder.is_empty() {
        return None;
    }
    let home = home.unwrap_or(Path::new("/"));
    if folder == "~" {
        return Some(home.to_path_buf());
    }
    // `join` keeps an absolute path as it is.
    Some(home.join(folder.strip_prefix("~/").unwrap_or(folder)))
}

/// Trim fields, drop empty profiles, and name unnamed ones after what they do.
pub fn normalize(profiles: &mut Vec<Profile>) {
    for profile in profiles.iter_mut() {
        for field in [&mut profile.name, &mut profile.folder, &mut profile.command] {
            *field = field.trim().to_string();
        }
        for pane in &mut profile.panes {
            pane.folder = pane.folder.trim().to_string();
            pane.command = pane.command.trim().to_string();
        }
        profile.panes.truncate(MAX_PANES - 1);
        if !crate::shortcuts::is_usable(&profile.shortcut) {
            profile.shortcut.clear();
        }
        if profile.name.is_empty() {
            let from = if profile.command.is_empty() {
                &profile.folder
            } else {
                &profile.command
            };
            profile.name = from.clone();
        }
    }
    // A name alone is kept: it opens a plain, named tab.
    profiles.retain(|profile| !profile.name.is_empty());
    profiles.truncate(MAX_PROFILES);
    // One key opens one profile.
    for i in 1..profiles.len() {
        let taken = profiles[..i]
            .iter()
            .any(|p| crate::shortcuts::same(&p.shortcut, &profiles[i].shortcut));
        if taken {
            profiles[i].shortcut.clear();
        }
    }
}

/// The profile named `name`, ignoring case.
pub fn find(profiles: &[Profile], name: &str) -> Option<usize> {
    let name = name.trim();
    profiles
        .iter()
        .position(|p| p.name.eq_ignore_ascii_case(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile(name: &str, folder: &str, command: &str) -> Profile {
        Profile {
            name: name.into(),
            folder: folder.into(),
            command: command.into(),
            ..Profile::default()
        }
    }

    fn panes(node: &Node) -> Vec<String> {
        match node {
            Node::Pane { cwd, .. } => vec![cwd.clone().unwrap_or_default()],
            Node::Split { start, end, .. } => [panes(start), panes(end)].concat(),
        }
    }

    fn cwds(n: usize) -> Vec<Option<String>> {
        (0..n).map(|i| Some(i.to_string())).collect()
    }

    #[test]
    fn side_by_side_panes_are_the_same_width() {
        let p = Profile::default();
        let tree = p.layout(cwds(3));
        assert_eq!(panes(&tree), ["0", "1", "2"]);
        let Node::Split {
            direction,
            ratio,
            end,
            ..
        } = &tree
        else {
            panic!()
        };
        assert_eq!(*direction, SplitDirection::Horizontal);
        assert!((ratio - 1.0 / 3.0).abs() < 1e-9);
        let Node::Split { ratio, .. } = end.as_ref() else {
            panic!()
        };
        assert_eq!(*ratio, 0.5);
        assert_eq!(
            p.layout(cwds(1)),
            Node::Pane {
                cwd: Some("0".into()),
                output: None
            }
        );
    }

    #[test]
    fn a_grid_fills_the_top_row_first() {
        let p = Profile {
            arrangement: Arrangement::Grid,
            ..Profile::default()
        };
        let tree = p.layout(cwds(5));
        assert_eq!(panes(&tree), ["0", "1", "2", "3", "4"]);
        let Node::Split {
            direction,
            start,
            end,
            ..
        } = &tree
        else {
            panic!()
        };
        assert_eq!(*direction, SplitDirection::Vertical);
        assert_eq!(panes(start), ["0", "1", "2"]);
        assert_eq!(panes(end), ["3", "4"]);
        // Two panes in a grid: just side by side.
        let Node::Split { direction, .. } = p.layout(cwds(2)) else {
            panic!()
        };
        assert_eq!(direction, SplitDirection::Horizontal);
    }

    #[test]
    fn extra_panes_default_to_the_profiles_folder() {
        let p = Profile {
            folder: "/srv/app".into(),
            command: "make run".into(),
            panes: vec![
                ExtraPane {
                    folder: String::new(),
                    command: "tail -f log".into(),
                },
                ExtraPane {
                    folder: "/tmp".into(),
                    command: String::new(),
                },
            ],
            ..Profile::default()
        };
        let starts = p.pane_starts();
        assert_eq!(starts.len(), 3);
        assert_eq!(starts[1].directory.as_deref(), Some(Path::new("/srv/app")));
        assert_eq!(starts[1].command, "tail -f log");
        assert_eq!(starts[2].directory.as_deref(), Some(Path::new("/tmp")));
    }

    #[test]
    fn shortcuts_must_be_usable_and_unique() {
        let mut profiles = vec![
            Profile {
                name: "a".into(),
                shortcut: "<Control><Alt>1".into(),
                ..Profile::default()
            },
            Profile {
                name: "b".into(),
                shortcut: "<Alt><Control>1".into(),
                ..Profile::default()
            },
            Profile {
                name: "c".into(),
                shortcut: "x".into(),
                ..Profile::default()
            },
        ];
        normalize(&mut profiles);
        assert_eq!(profiles[0].shortcut, "<Control><Alt>1");
        assert!(profiles[1].shortcut.is_empty());
        assert!(profiles[2].shortcut.is_empty());
        assert_eq!(find(&profiles, " B "), Some(1));
        assert_eq!(find(&profiles, "zz"), None);
    }

    #[test]
    fn folders_expand_from_home() {
        let home = Some(Path::new("/home/me"));
        assert_eq!(expand("", home), None);
        assert_eq!(expand(" ~ ", home), Some("/home/me".into()));
        assert_eq!(expand("~/src/app", home), Some("/home/me/src/app".into()));
        assert_eq!(expand("src", home), Some("/home/me/src".into()));
        assert_eq!(expand("/srv", home), Some("/srv".into()));
    }

    #[test]
    fn empty_profiles_go_and_unnamed_ones_get_a_name() {
        let mut profiles = vec![
            profile(" Server ", "", " ssh box "),
            profile("", "", ""),
            profile("", "~/src", ""),
            profile("", "~/src", "make watch"),
        ];
        normalize(&mut profiles);
        assert_eq!(
            profiles,
            vec![
                profile("Server", "", "ssh box"),
                profile("~/src", "~/src", ""),
                profile("make watch", "~/src", "make watch"),
            ]
        );
    }
}
