//! The recently opened projects, and where the last new project was made.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{AppError, Result};
use crate::files::replace_file;
use crate::settings::CONFIG_FOLDER;

const MAX_PROJECTS: usize = 12;

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    /// The folder that new projects are created in.
    location: Option<PathBuf>,
    /// The most recent one comes first.
    projects: Vec<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecentProject {
    pub name: String,
    pub path: String,
    /// False when the folder is gone, for example because a drive isn't connected.
    pub available: bool,
}

#[derive(Debug)]
pub struct RecentStore {
    file: PathBuf,
}

impl RecentStore {
    pub fn new(config_dir: &Path) -> Self {
        Self {
            file: config_dir.join(CONFIG_FOLDER).join("recent.json"),
        }
    }

    /// A list that is missing or damaged counts as empty. It is only a convenience.
    fn load(&self) -> Saved {
        fs::read(&self.file)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    fn save(&self, saved: &Saved) -> Result<()> {
        let failed = |e| AppError::io("save the list of recent projects", e);
        if let Some(folder) = self.file.parent() {
            fs::create_dir_all(folder).map_err(failed)?;
        }
        let json = serde_json::to_vec_pretty(saved).map_err(|e| failed(e.into()))?;
        replace_file(&self.file, &json, None).map_err(failed)
    }

    pub fn list(&self) -> Vec<RecentProject> {
        self.load()
            .projects
            .iter()
            .map(|path| RecentProject {
                name: path
                    .file_name()
                    .unwrap_or(path.as_os_str())
                    .to_string_lossy()
                    .into_owned(),
                path: path.display().to_string(),
                available: path.is_dir(),
            })
            .collect()
    }

    /// Finds a listed project by the path that [`list`](Self::list) gave. The UI can't open any
    /// other folder without the native picker.
    pub fn find(&self, path: &str) -> Option<PathBuf> {
        let mut projects = self.load().projects.into_iter();
        projects.find(|listed| listed.display().to_string() == path)
    }

    /// Puts a project at the top of the list.
    pub fn opened(&self, folder: &Path) -> Result<()> {
        // JSON can't hold such a path, and one of these must not stop the others being saved.
        if folder.to_str().is_none() {
            return Ok(());
        }
        let mut saved = self.load();
        saved.projects.retain(|path| path != folder);
        saved.projects.insert(0, folder.to_path_buf());
        saved.projects.truncate(MAX_PROJECTS);
        self.save(&saved)
    }

    pub fn forget(&self, path: &str) -> Result<()> {
        let mut saved = self.load();
        saved
            .projects
            .retain(|listed| listed.display().to_string() != path);
        self.save(&saved)
    }

    /// The folder last chosen for new projects, if it still exists.
    pub fn location(&self) -> Option<PathBuf> {
        self.load().location.filter(|folder| folder.is_dir())
    }

    pub fn set_location(&self, folder: &Path) -> Result<()> {
        if folder.to_str().is_none() {
            return Err(AppError::UnsuitableFolder(
                "The name of that folder isn't valid text, so it can't be used.".into(),
            ));
        }
        let mut saved = self.load();
        saved.location = Some(folder.to_path_buf());
        self.save(&saved)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_latest_projects_first_without_repeats() {
        let tmp = tempfile::tempdir().unwrap();
        let store = RecentStore::new(tmp.path());
        assert!(store.list().is_empty());
        let here = tmp.path().join("here");
        fs::create_dir(&here).unwrap();
        for folder in [Path::new("/gone/a"), &here, Path::new("/gone/a")] {
            store.opened(folder).unwrap();
        }
        let list = store.list();
        assert_eq!(list.len(), 2);
        assert_eq!((list[0].name.as_str(), list[0].available), ("a", false));
        assert_eq!((list[1].name.as_str(), list[1].available), ("here", true));

        store.forget("/gone/a").unwrap();
        assert_eq!(store.find("/gone/a"), None);
        assert_eq!(store.find("/etc"), None);
        assert_eq!(store.find(here.to_str().unwrap()), Some(here));

        for number in 0..20 {
            store.opened(&tmp.path().join(number.to_string())).unwrap();
        }
        assert_eq!(store.list().len(), MAX_PROJECTS);
        assert_eq!(store.list()[0].name, "19");
    }

    #[test]
    fn remembers_the_location_while_it_exists() {
        let tmp = tempfile::tempdir().unwrap();
        let store = RecentStore::new(tmp.path());
        let folder = tmp.path().join("papers");
        fs::create_dir(&folder).unwrap();
        store.set_location(&folder).unwrap();
        store.opened(Path::new("/x")).unwrap();
        assert_eq!(store.location(), Some(folder.clone()));
        fs::remove_dir(&folder).unwrap();
        assert_eq!(store.location(), None);
    }

    #[test]
    fn a_damaged_list_counts_as_empty() {
        let tmp = tempfile::tempdir().unwrap();
        let store = RecentStore::new(tmp.path());
        fs::create_dir_all(store.file.parent().unwrap()).unwrap();
        fs::write(&store.file, "{oops").unwrap();
        assert!(store.list().is_empty());
        store.opened(Path::new("/x")).unwrap();
        assert_eq!(store.list().len(), 1);
    }
}
