//! The projects of Hermes: names for folders on its machine. A chat belongs to the project that its folder is
//! in, unless somebody put it into another one.

use crate::ids::ProfileId;
use gpui::SharedString;
use serde::Deserialize;
use std::collections::HashMap;

const SEPARATORS: [char; 2] = ['/', '\\'];

/// A project as a profile has it.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Entry {
    id: SharedString,
    name: SharedString,
    primary_path: Option<String>,
    #[serde(default)]
    archived: bool,
    #[serde(default)]
    folders: Vec<Folder>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct Folder {
    path: String,
}

/// Where a chat of a project starts.
#[derive(Clone, Debug, PartialEq)]
pub struct Home {
    pub profile: ProfileId,
    /// The project's id in that profile.
    pub id: SharedString,
    pub name: SharedString,
    pub folder: Option<SharedString>,
}

/// A project, which several profiles can have.
pub struct Project {
    /// Stays the same between launches.
    pub key: SharedString,
    pub name: SharedString,
    pub homes: Vec<Home>,
}

/// Where a chat is.
#[derive(Clone, Debug, Default)]
pub struct Location {
    /// The project that it was put into. It is empty if it was taken out of all.
    pub project: Option<SharedString>,
    pub folder: Option<String>,
    /// The repository that its folder is a part of.
    pub repository: Option<String>,
}

/// The projects of a machine.
#[derive(Default)]
pub struct Projects {
    entries: HashMap<ProfileId, Vec<Entry>>,
    all: Vec<Project>,
    by_folder: HashMap<String, usize>,
}

impl Projects {
    /// Takes over what some profiles have. The others keep what was known.
    pub fn update(&mut self, new: Vec<(ProfileId, Vec<Entry>)>) -> bool {
        let has_changed = new.iter().any(|(profile, entries)| self.entries.get(profile) != Some(entries));
        if !has_changed {
            return false;
        }
        self.entries.extend(new);
        self.all.clear();
        self.by_folder.clear();
        let mut profiles: Vec<_> = self.entries.iter().collect();
        profiles.sort_by_key(|(profile, _)| *profile);
        for (profile, entries) in profiles {
            for entry in entries.iter().filter(|entry| !entry.archived) {
                let folder = entry.primary_path.as_deref().map(trimmed).filter(|path| !path.is_empty());
                let key = SharedString::from(folder.unwrap_or(&entry.id).to_owned());
                let index = self.all.iter().position(|project| project.key == key);
                let index = index.unwrap_or_else(|| {
                    self.all.push(Project { key, name: entry.name.clone(), homes: Vec::new() });
                    self.all.len() - 1
                });
                self.all[index].homes.push(Home {
                    profile: profile.clone(),
                    id: entry.id.clone(),
                    name: entry.name.clone(),
                    folder: folder.map(|path| path.to_owned().into()),
                });
                for path in entry.folders.iter().map(|folder| trimmed(&folder.path)).chain(folder) {
                    self.by_folder.entry(path.to_owned()).or_insert(index);
                }
            }
        }
        true
    }

    pub fn all(&self) -> &[Project] {
        &self.all
    }

    /// The index of the project that a chat belongs to.
    pub fn of(&self, profile: &ProfileId, location: &Location) -> Option<usize> {
        if self.all.is_empty() {
            return None;
        }
        if let Some(id) = &location.project {
            let is_it = |home: &Home| home.id == *id && home.profile == *profile;
            let index = self.all.iter().position(|project| project.homes.iter().any(is_it));
            // It may be archived or deleted, and then the folder counts.
            if id.is_empty() || index.is_some() {
                return index;
            }
        }
        let folders = [&location.folder, &location.repository].into_iter().flatten();
        let found = folders.filter_map(|path| self.around(path));
        found.reduce(|best, it| if it.0 > best.0 { it } else { best }).map(|(_, index)| index)
    }

    /// The innermost folder of a project that `path` is in, as its length, and the project.
    fn around(&self, path: &str) -> Option<(usize, usize)> {
        let mut path = trimmed(path);
        while !path.is_empty() {
            if let Some(index) = self.by_folder.get(path) {
                return Some((path.len(), *index));
            }
            path = trimmed(&path[..path.rfind(SEPARATORS)?]);
        }
        None
    }
}

fn trimmed(path: &str) -> &str {
    path.trim().trim_end_matches(SEPARATORS)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn projects() -> Projects {
        let entries = |value| serde_json::from_value::<Vec<Entry>>(value).unwrap();
        let mut projects = Projects::default();
        let own = entries(json!([
            {"id": "p_1", "name": "Shop", "primary_path": "/srv/shop",
             "folders": [{"path": "/srv/shop"}, {"path": "/srv/shop-api/"}]},
            {"id": "p_2", "name": "Theme", "primary_path": "/srv/shop/theme", "folders": []},
            {"id": "p_3", "name": "Old", "primary_path": "/srv/old", "archived": true},
            {"id": "p_4", "name": "Ideas", "primary_path": null},
        ]));
        let work = entries(json!([{"id": "p_9", "name": "Shop", "primary_path": "/srv/shop/"}]));
        assert!(projects.update(vec![("default".into(), own), ("work".into(), work.clone())]));
        assert!(!projects.update(vec![("work".into(), work)]));
        projects
    }

    fn found(profile: &str, project: Option<&str>, folder: Option<&str>) -> Option<String> {
        let projects = projects();
        let project = project.map(|id| id.to_owned().into());
        let location = Location { project, folder: folder.map(str::to_owned), repository: None };
        projects.of(&profile.into(), &location).map(|index| projects.all()[index].name.to_string())
    }

    #[test]
    fn profiles_share_a_project_with_the_same_folder() {
        let projects = projects();
        let names: Vec<_> = projects.all().iter().map(|it| (&*it.name, it.homes.len())).collect();
        assert_eq!(names, [("Shop", 2), ("Theme", 1), ("Ideas", 1)]);
    }

    #[test]
    fn the_innermost_folder_counts() {
        assert_eq!(found("default", None, Some("/srv/shop/src")).as_deref(), Some("Shop"));
        assert_eq!(found("default", None, Some("/srv/shop-api")).as_deref(), Some("Shop"));
        assert_eq!(found("default", None, Some("/srv/shop/theme/css")).as_deref(), Some("Theme"));
        assert_eq!(found("default", None, Some("/srv/shopping")), None);
        assert_eq!(found("default", None, Some("/srv/old")), None);
        assert_eq!(found("default", None, Some("/")), None);
        assert_eq!(found("default", None, None), None);
    }

    #[test]
    fn a_choice_counts_more_than_the_folder() {
        assert_eq!(found("default", Some("p_4"), Some("/srv/shop")).as_deref(), Some("Ideas"));
        assert_eq!(found("default", Some(""), Some("/srv/shop")), None);
        // The project of another profile, and one that is archived.
        assert_eq!(found("work", Some("p_4"), Some("/srv/shop")).as_deref(), Some("Shop"));
        assert_eq!(found("default", Some("p_3"), Some("/srv/shop")).as_deref(), Some("Shop"));
    }
}
