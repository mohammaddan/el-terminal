//! Launch profiles: a named folder and command, opened in a new tab from the
//! command palette or the menu. Edited in Settings → Profiles.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

const MAX_PROFILES: usize = 50;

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
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile(name: &str, folder: &str, command: &str) -> Profile {
        Profile {
            name: name.into(),
            folder: folder.into(),
            command: command.into(),
        }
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
