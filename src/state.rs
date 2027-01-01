//! What the running app keeps in memory, and everything the window can ask for. Paths are always
//! relative to the open project; the only way to reach another folder is the native picker.
//!
//! All of this may wait for the disk, so the window calls it from another thread.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::compile::{self, CompileResult, Compiler, Job, last_good_pdf};
use crate::error::{AppError, Result};
use crate::files::{self, LineEnding, TextFile, Tree};
use crate::index::{self, ProjectIndex};
use crate::paths::ProjectRoot;
use crate::project::{ProjectConfig, ProjectStore, Session, main_file_candidates};
use crate::recent::{RecentProject, RecentStore};
use crate::settings::{LoadedSettings, Settings, SettingsStore};
use crate::snap;
use crate::sync::{self, SourceLine, Spot};
use crate::templates::{self, Template};
use crate::watcher::{Change, ProjectWatcher};

#[derive(Debug, Clone)]
pub struct ProjectInfo {
    /// Sent back with every file operation, so that a late request from a project that was
    /// just closed can never touch the one opened after it.
    pub id: u64,
    pub name: String,
    pub path: String,
    /// Set when outside changes can't be watched. The project still works.
    pub warning: Option<String>,
}

pub struct OpenProject {
    id: u64,
    root: ProjectRoot,
    _watcher: Option<ProjectWatcher>,
}

pub struct AppState {
    project: Mutex<Option<OpenProject>>,
    next_id: Mutex<u64>,
    settings: Mutex<SettingsStore>,
    projects: Mutex<ProjectStore>,
    recent: Mutex<RecentStore>,
    compiler: Compiler,
    /// The user's home folder, which is too broad to be a project.
    home: Option<PathBuf>,
    /// Where new projects go until the user chooses a place.
    usual_folder: Option<PathBuf>,
    /// Held during operations that change files, so that checks and writes don't interleave.
    writing: Mutex<()>,
}

/// A panic elsewhere must not make the app unusable, so a poisoned lock is still used.
pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl AppState {
    pub fn new(config_dir: &Path, home: Option<PathBuf>, usual_folder: Option<PathBuf>) -> Self {
        Self {
            home,
            usual_folder,
            project: Mutex::new(None),
            next_id: Mutex::new(1),
            settings: Mutex::new(SettingsStore::new(config_dir)),
            projects: Mutex::new(ProjectStore::new(config_dir)),
            recent: Mutex::new(RecentStore::new(config_dir)),
            compiler: Compiler::default(),
            writing: Mutex::new(()),
        }
    }

    /// Opens a folder that the user chose in the native picker. `on_change` is told about changes
    /// made by other programs.
    pub fn open_folder(
        &self,
        folder: &Path,
        on_change: impl Fn(u64, Change) + Send + 'static,
    ) -> Result<ProjectInfo> {
        let mut info = self.open_project(folder, |id, root| {
            ProjectWatcher::start(root, move |change| on_change(id, change))
        })?;
        // The project is open at this point, so a problem with the list is only worth a warning.
        if let Err(e) = lock(&self.recent).opened(self.root(info.id)?.path()) {
            info.warning.get_or_insert(e.to_string());
        }
        Ok(info)
    }

    /// Opens a project from the list of recent ones, and no other folder.
    pub fn open_recent(
        &self,
        path: &str,
        on_change: impl Fn(u64, Change) + Send + 'static,
    ) -> Result<ProjectInfo> {
        let listed = lock(&self.recent).find(path);
        let folder = listed
            .filter(|folder| folder.is_dir())
            .ok_or_else(|| AppError::NotFound(path.to_owned()))?;
        self.open_folder(&folder, on_change)
    }

    /// Creates a project in the chosen location and opens it.
    pub fn create_project(
        &self,
        name: &str,
        template: Template,
        on_change: impl Fn(u64, Change) + Send + 'static,
    ) -> Result<ProjectInfo> {
        let location = self.new_project_location().ok_or_else(|| {
            AppError::UnsuitableFolder("Choose a location for the new project first.".into())
        })?;
        let folder = templates::create_project(&location, name, template)?;
        self.open_folder(&folder, on_change)
    }

    fn open_project(
        &self,
        folder: &Path,
        start_watching: impl FnOnce(u64, &ProjectRoot) -> Result<ProjectWatcher>,
    ) -> Result<ProjectInfo> {
        if let Some(reason) = snap::explain_no_access(folder) {
            return Err(AppError::UnsuitableFolder(reason));
        }
        let root = ProjectRoot::open(folder)?;
        let home = self.home.as_ref().and_then(|h| h.canonicalize().ok());
        if root.path().parent().is_none() || home.as_deref() == Some(root.path()) {
            return Err(AppError::UnsuitableFolder(format!(
                "{} is too broad to open as a project. Choose the folder that holds your .tex files.",
                root.path().display()
            )));
        }
        let id = {
            let mut next = lock(&self.next_id);
            let id = *next;
            *next += 1;
            id
        };
        let (watcher, warning) = match start_watching(id, &root) {
            Ok(watcher) => (Some(watcher), None),
            Err(e) => (None, Some(e.to_string())),
        };
        let info = ProjectInfo {
            id,
            name: root.path().file_name().map_or_else(
                || root.path().display().to_string(),
                |name| name.to_string_lossy().into_owned(),
            ),
            path: root.path().display().to_string(),
            warning,
        };
        self.compiler.stop();
        // Wait for a save in progress to finish before switching.
        let _writing = lock(&self.writing);
        *lock(&self.project) = Some(OpenProject {
            id,
            root,
            _watcher: watcher,
        });
        Ok(info)
    }

    pub fn close_project(&self) {
        self.compiler.stop();
        let _writing = lock(&self.writing);
        *lock(&self.project) = None;
    }

    /// The folder that contains the open project, where related projects are likely to be.
    pub fn project_parent(&self) -> Option<PathBuf> {
        let project = lock(&self.project);
        let parent = project.as_ref()?.root.path().parent()?;
        Some(parent.to_path_buf())
    }

    /// The folder of the open project, provided it is still the one the caller means.
    fn root(&self, project_id: u64) -> Result<ProjectRoot> {
        match lock(&self.project).as_ref() {
            None => Err(AppError::NoProject),
            Some(project) if project.id != project_id => Err(AppError::StaleProject),
            Some(project) => Ok(project.root.clone()),
        }
    }
}

/// What to compile, and what else could be.
#[derive(Debug, Clone)]
pub struct ProjectSetup {
    pub config: ProjectConfig,
    /// Files with a `\documentclass`, for choosing the main file.
    pub candidates: Vec<String>,
}

impl ProjectSetup {
    /// The document that the PDF and the problems are about: the one compiled last, or the only
    /// one. `None` when there is none or the user has yet to choose.
    pub fn main_file(&self) -> Option<&str> {
        match (&self.config.main_file, self.candidates.as_slice()) {
            (Some(main), _) => Some(main),
            (None, [only]) => Some(only),
            _ => None,
        }
    }

    /// What to compile while a file is open: that file, if it is a document of its own. Chapters
    /// and files such as bibliographies aren't, so those compile the document from before.
    pub fn file_to_compile(&self, open: Option<&str>) -> Option<&str> {
        let is_open = |file: &&String| Some(file.as_str()) == open;
        let document = self.candidates.iter().find(is_open);
        document.map(String::as_str).or_else(|| self.main_file())
    }
}

/// Settings and projects.
impl AppState {
    pub fn load_settings(&self) -> LoadedSettings {
        lock(&self.settings).load()
    }

    pub fn save_settings(&self, settings: &Settings) -> Result<()> {
        lock(&self.settings).save(settings)
    }

    pub fn recent_projects(&self) -> Vec<RecentProject> {
        lock(&self.recent).list()
    }

    pub fn forget_recent(&self, path: &str) -> Result<()> {
        lock(&self.recent).forget(path)
    }

    /// The folder in which `create_project` would create a project.
    pub fn new_project_location(&self) -> Option<PathBuf> {
        let chosen = lock(&self.recent).location();
        chosen.or_else(|| self.usual_folder.clone())
    }

    pub fn set_new_project_location(&self, folder: &Path) -> Result<()> {
        if let Some(reason) = snap::explain_no_access(folder) {
            return Err(AppError::UnsuitableFolder(reason));
        }
        lock(&self.recent).set_location(folder)
    }

    pub fn usual_folder(&self) -> Option<PathBuf> {
        self.usual_folder.clone()
    }

    pub fn load_session(&self, project_id: u64) -> Result<Session> {
        let root = self.root(project_id)?;
        Ok(lock(&self.projects).load_session(&root))
    }

    pub fn save_session(&self, project_id: u64, session: &Session) -> Result<()> {
        let root = self.root(project_id)?;
        lock(&self.projects).save_session(&root, session)
    }

    pub fn load_setup(&self, project_id: u64) -> Result<ProjectSetup> {
        let root = self.root(project_id)?;
        let mut config = lock(&self.projects).load(&root)?;
        // Forget a main file that is gone, so that the user is asked again.
        if let Some(main) = &config.main_file
            && root.resolve_existing(main).is_err()
        {
            config.main_file = None;
        }
        Ok(ProjectSetup {
            config,
            candidates: main_file_candidates(&root)?,
        })
    }

    pub fn save_config(&self, project_id: u64, config: &ProjectConfig) -> Result<()> {
        let root = self.root(project_id)?;
        if let Some(main) = &config.main_file {
            root.resolve_existing(main)?;
        }
        lock(&self.projects).save(&root, config)
    }
}

/// Files.
impl AppState {
    pub fn list_tree(&self, project_id: u64) -> Result<Tree> {
        files::list_tree(&self.root(project_id)?)
    }

    pub fn read_text(&self, project_id: u64, path: &str) -> Result<TextFile> {
        files::read_text(&self.root(project_id)?, path)
    }

    pub fn read_image(&self, project_id: u64, path: &str) -> Result<Vec<u8>> {
        files::read_image(&self.root(project_id)?, path)
    }

    /// Saves a file, provided the disk still holds the `expected` version. Returns the new one.
    pub fn write_text(
        &self,
        project_id: u64,
        path: &str,
        content: &str,
        line_ending: LineEnding,
        expected: Option<&str>,
    ) -> Result<String> {
        let _writing = lock(&self.writing);
        files::write_text(
            &self.root(project_id)?,
            path,
            content,
            line_ending,
            expected,
        )
    }

    pub fn create_entry(
        &self,
        project_id: u64,
        parent: &str,
        name: &str,
        folder: bool,
    ) -> Result<String> {
        let _writing = lock(&self.writing);
        files::create_entry(&self.root(project_id)?, parent, name, folder)
    }

    pub fn rename_entry(&self, project_id: u64, path: &str, name: &str) -> Result<String> {
        let _writing = lock(&self.writing);
        files::rename_entry(&self.root(project_id)?, path, name)
    }

    pub fn trash_entry(&self, project_id: u64, path: &str) -> Result<()> {
        let _writing = lock(&self.writing);
        files::trash_entry(&self.root(project_id)?, path)
    }

    /// What autocomplete can offer from the project's own files.
    pub fn index_project(
        &self,
        project_id: u64,
        unsaved: &HashMap<String, String>,
    ) -> Result<ProjectIndex> {
        index::index_project(&self.root(project_id)?, unsaved)
    }
}

/// Compiling, and what comes out of it.
impl AppState {
    /// Compiles the project and returns when it is done. The options come from the saved project
    /// settings, so that shell escape can only be on if it was turned on for this project.
    pub fn compile(&self, project_id: u64, main_file: String) -> Result<CompileResult> {
        let root = self.root(project_id)?;
        let config = lock(&self.projects).load(&root)?;
        let job = Job {
            main_file,
            engine: config.engine,
            shell_escape: config.shell_escape,
        };
        self.compiler.run(&root, &job)
    }

    pub fn stop_compile(&self) {
        self.compiler.stop();
    }

    /// The PDF from the last compile without errors, if there is one.
    pub fn read_pdf(&self, project_id: u64, main_file: &str) -> Result<Option<Vec<u8>>> {
        last_good_pdf(&self.root(project_id)?, main_file)?
            .map(|path| files::read_pdf(&path))
            .transpose()
    }

    /// The log of the last compile, if there is one.
    pub fn read_log(&self, project_id: u64, main_file: &str) -> Result<Option<String>> {
        compile::read_log(&self.root(project_id)?, main_file)
    }

    /// Where a line of the source is in the PDF, or `None` if it isn't in there.
    pub fn find_in_pdf(
        &self,
        project_id: u64,
        main_file: &str,
        file: &str,
        line: u32,
    ) -> Result<Option<Spot>> {
        sync::find_in_pdf(&self.root(project_id)?, main_file, file, line)
    }

    /// Which line of the source a point in the PDF comes from.
    pub fn find_source(
        &self,
        project_id: u64,
        main_file: &str,
        page: u32,
        x: f64,
        y: f64,
    ) -> Result<Option<SourceLine>> {
        sync::find_source(&self.root(project_id)?, main_file, page, x, y)
    }
}

/// Saves a copy of a finished PDF in a place chosen in the native dialog.
pub fn export_pdf(bytes: &[u8], target: &Path) -> Result<()> {
    files::replace_file(target, bytes, None)
        .map_err(|e| AppError::io(format!("save {}", target.display()), e))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn no_watcher(_: u64, _: &ProjectRoot) -> Result<ProjectWatcher> {
        Err(AppError::Watch("not in this test".into()))
    }

    #[test]
    fn requests_from_a_closed_project_are_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let sub = tempfile::tempdir().unwrap();
        let state = AppState::new(tmp.path(), Some(tmp.path().to_owned()), None);
        assert!(matches!(state.root(1), Err(AppError::NoProject)));
        let first = state.open_project(sub.path(), no_watcher).unwrap();
        assert!(state.root(first.id).is_ok());
        let second = state.open_project(sub.path(), no_watcher).unwrap();
        assert!(matches!(state.root(first.id), Err(AppError::StaleProject)));
        assert!(state.root(second.id).is_ok());
        state.close_project();
        assert!(matches!(state.root(second.id), Err(AppError::NoProject)));
    }

    #[test]
    fn compiles_the_open_file_if_it_is_a_document() {
        let setup = |main: Option<&str>, candidates: &[&str]| {
            let mut config = ProjectConfig::default();
            config.main_file = main.map(str::to_owned);
            let candidates = candidates.iter().map(|&file| file.to_owned()).collect();
            ProjectSetup { config, candidates }
        };
        let two = setup(Some("cv.tex"), &["cv.tex", "letter.tex"]);
        assert_eq!(two.file_to_compile(Some("letter.tex")), Some("letter.tex"));
        assert_eq!(two.file_to_compile(Some("cv.tex")), Some("cv.tex"));
        // Not documents, so the one from before.
        assert_eq!(two.file_to_compile(Some("chapter.tex")), Some("cv.tex"));
        assert_eq!(two.file_to_compile(None), Some("cv.tex"));

        let undecided = setup(None, &["cv.tex", "letter.tex"]);
        assert_eq!(undecided.file_to_compile(Some("cv.tex")), Some("cv.tex"));
        assert_eq!(undecided.file_to_compile(Some("chapter.tex")), None);
        let one = setup(None, &["cv.tex"]);
        assert_eq!(one.file_to_compile(Some("chapter.tex")), Some("cv.tex"));
    }

    #[test]
    fn the_home_folder_and_filesystem_root_are_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let state = AppState::new(tmp.path(), Some(tmp.path().to_owned()), None);
        for folder in [Path::new("/"), tmp.path()] {
            assert!(matches!(
                state.open_project(folder, no_watcher),
                Err(AppError::UnsuitableFolder(_))
            ));
        }
    }
}
