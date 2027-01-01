//! What the user can do with projects, files and tabs.

use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;

use gtk::prelude::*;

use super::ask::{Look, Question};
use super::documents::Tab;
use super::{App, Tone};
use crate::error::{AppError, Result};
use crate::files::{Entry, EntryKind};
use crate::paths::{base_name, is_within, parent_of};
use crate::project::Session;
use crate::state::{AppState, ProjectInfo};
use crate::templates::Template;
use crate::watcher::Change;

type OnChange = Box<dyn Fn(u64, Change) + Send>;

impl App {
    /// Reports changes that other programs make to the project. It is called on another thread.
    fn change_reporter(&self) -> OnChange {
        let changes = self.changes.clone();
        Box::new(move |project, change| {
            let _ = changes.unbounded_send((project, change));
        })
    }

    /// Opens the project that `open` comes up with. Gives false when the user stays instead.
    async fn switch_project(
        self: &Rc<Self>,
        open: impl FnOnce(&AppState, OnChange) -> Result<Option<ProjectInfo>> + Send + 'static,
    ) -> Result<bool> {
        if self.flags.switching.replace(true) {
            return Ok(false);
        }
        let result = async {
            if !self.confirm_leaving().await {
                return Ok(false);
            }
            let on_change = self.change_reporter();
            let project = self.background(move |core| open(core, on_change)).await?;
            self.enter(project).await;
            Ok(true)
        }
        .await;
        self.flags.switching.set(false);
        result
    }

    async fn enter(self: &Rc<Self>, project: Option<ProjectInfo>) {
        self.flags.restoring.set(true);
        self.pdf.remember_position();
        for tab in self.documents.all() {
            self.force_close(&tab);
        }
        *self.project.borrow_mut() = project.map(Rc::new);
        self.index.take();
        self.tree.clear();
        self.forget_compile();
        self.show_project();
        if let Some(project) = self.project() {
            if let Some(warning) = &project.warning {
                self.notify(Tone::Error, warning);
            }
            futures_util::join!(
                self.refresh_tree(),
                async {
                    self.refresh_setup().await;
                },
                self.restore_tabs(project.id),
            );
        }
        self.flags.restoring.set(false);
        self.save_session();
    }

    /// Lets the user choose a folder. Gives `None` when they change their mind.
    pub async fn choose_folder(
        &self,
        parent: &impl IsA<gtk::Window>,
        title: &str,
        start: Option<PathBuf>,
    ) -> Option<PathBuf> {
        let chooser = gtk::FileChooserNative::new(
            Some(title),
            Some(parent),
            gtk::FileChooserAction::SelectFolder,
            Some("Choose"),
            None,
        );
        chooser.set_modal(true);
        if let Some(start) = start {
            // Without this, the window only starts somewhere else.
            let _ = chooser.set_current_folder(Some(&gtk::gio::File::for_path(start)));
        }
        let answer = chooser.run_future().await;
        let chosen = chooser.file().and_then(|file| file.path());
        chooser.destroy();
        chosen.filter(|_| answer == gtk::ResponseType::Accept)
    }

    pub fn open_folder(self: &Rc<Self>) {
        self.spawn(async move |app| {
            if app.flags.switching.get() {
                return;
            }
            let start = app
                .core
                .project_parent()
                .or_else(|| app.core.usual_folder());
            let title = "Open folder";
            let Some(folder) = app.choose_folder(&app.window.root, title, start).await else {
                return;
            };
            let open = move |core: &AppState, on_change: OnChange| {
                core.open_folder(&folder, on_change).map(Some)
            };
            if let Err(error) = app.switch_project(open).await {
                app.report(&error);
            }
        });
    }

    pub fn open_recent(self: &Rc<Self>, path: String) {
        self.spawn(async move |app| {
            let open = move |core: &AppState, on_change: OnChange| {
                core.open_recent(&path, on_change).map(Some)
            };
            if let Err(error) = app.switch_project(open).await {
                app.report(&error);
                app.refresh_recent().await;
            }
        });
    }

    /// Creates a project and opens its main file. Gives false when the user stays instead.
    pub async fn create_project(self: &Rc<Self>, name: String, template: Template) -> Result<bool> {
        let create = move |core: &AppState, on_change: OnChange| {
            core.create_project(&name, template, on_change).map(Some)
        };
        let created = self.switch_project(create).await?;
        if created && self.documents.all().is_empty() {
            self.open_file("main.tex").await;
        }
        Ok(created)
    }

    pub fn close_project(self: &Rc<Self>) {
        self.spawn(async move |app| {
            let close = |core: &AppState, _: OnChange| {
                core.close_project();
                Ok(None)
            };
            if let Err(error) = app.switch_project(close).await {
                app.report(&error);
            }
        });
    }

    /// Settles everything that would be lost by leaving the project. Gives false to stay.
    pub async fn confirm_leaving(self: &Rc<Self>) -> bool {
        if !self.settle_edits().await {
            return false;
        }
        // Wait until the tabs have been saved.
        drop(self.saving_session.lock().await);
        true
    }

    async fn settle_edits(self: &Rc<Self>) -> bool {
        if self.settings.borrow().autosave {
            self.save_all(false).await;
        }
        let unsaved = self.documents.dirty_paths();
        let title = match unsaved.len() {
            0 => return true,
            1 => "Save your changes?".to_owned(),
            count => format!("Save changes to {count} files?"),
        };
        let save = if unsaved.len() == 1 {
            "Save"
        } else {
            "Save all"
        };
        let mut question = Question::new(title, "Edits you don't save will be lost.")
            .answer(None, "Cancel", Look::Plain)
            .answer(Some(false), "Don't save", Look::Danger)
            .answer(Some(true), save, Look::Suggested);
        question.items = unsaved;
        match self.ask(question).await.flatten() {
            None => false,
            Some(false) => true,
            Some(true) => self.save_all(true).await,
        }
    }

    // ------------------------------------------------------------ the list of files

    pub fn refresh_tree_soon(self: &Rc<Self>) {
        self.spawn(|app| async move { app.refresh_tree().await });
    }

    /// Lists the folder again. Requests that arrive meanwhile are combined into one more run.
    pub async fn refresh_tree(self: &Rc<Self>) {
        if self.flags.listing.replace(true) {
            self.flags.list_again.set(true);
            return;
        }
        loop {
            self.flags.list_again.set(false);
            let Some(project) = self.project_id() else {
                break;
            };
            let listed = self.background(move |core| core.list_tree(project)).await;
            // Another project may have been opened meanwhile, which then needs its own list.
            let current = self.project_id() == Some(project);
            match listed {
                Ok(listed) if current => {
                    self.tree.set_files(listed);
                    self.show_tree();
                }
                Err(error) if current => self.report(&error),
                _ => {}
            }
            if current && !self.flags.list_again.get() {
                break;
            }
        }
        self.flags.listing.set(false);
    }

    /// Reacts to a change that another program made.
    pub fn project_changed(self: &Rc<Self>, project: u64, change: &Change) {
        if self.project_id() != Some(project) {
            return;
        }
        if let Some(error) = &change.error {
            let text = format!("Watching the folder had a problem: {error}");
            self.notify(Tone::Error, &text);
        }
        if change.structure {
            self.refresh_tree_soon();
        }
        for tab in self.documents.all() {
            // A changed folder path stands for everything inside it.
            let path = tab.path();
            if change.everything || change.paths.iter().any(|changed| is_within(&path, changed)) {
                self.recheck(tab);
            }
        }
    }

    /// Looks at everything again, in case changes were missed.
    pub fn recheck_all(self: &Rc<Self>) {
        if self.project_id().is_some() {
            self.refresh_tree_soon();
            for doc in self.documents.texts() {
                self.recheck(doc.0);
            }
        }
    }

    fn recheck(self: &Rc<Self>, tab: Rc<Tab>) {
        self.spawn(async move |app| {
            let doc = app.documents.texts().find(|doc| Rc::ptr_eq(&doc.0, &tab));
            match doc {
                Some(doc) => {
                    app.check_disk(&doc, true).await;
                }
                None => app.reload_picture(&tab).await,
            }
        });
    }

    // ------------------------------------------------------------ tabs

    /// Opens the tabs that were open when the project was last used.
    async fn restore_tabs(self: &Rc<Self>, project: u64) {
        let session = match self
            .background(move |core| core.load_session(project))
            .await
        {
            Ok(session) => session,
            Err(error) => return self.report(&error),
        };
        for path in &session.tabs {
            match self.load_tab(project, path).await {
                Ok(_) => {}
                Err(AppError::StaleProject) => return,
                Err(error) => self.report(&error),
            }
        }
        let front = session.active.and_then(|path| self.documents.find(&path));
        // The user may have opened a file already, which then stays in front.
        let untouched = self.flags.jump.get() == 0;
        if let Some(tab) = front.filter(|_| untouched) {
            self.documents.tabs.set_selected_page(&tab.page);
        }
    }

    /// Remembers the open tabs. Changes made while saving are saved together afterwards.
    pub fn save_session(self: &Rc<Self>) {
        let Some(project) = self.project_id() else {
            return;
        };
        if self.flags.restoring.get() {
            return;
        }
        self.spawn(async move |app| {
            let _saving = app.saving_session.lock().await;
            if app.project_id() != Some(project) || app.flags.restoring.get() {
                return;
            }
            let session = Session {
                tabs: app.documents.paths(),
                active: app.documents.active().map(|tab| tab.path()),
            };
            let saved = app.background(move |core| core.save_session(project, &session));
            if let Err(error) = saved.await {
                app.report(&error);
            }
        });
    }

    /// Opens a file and brings it to the front. Gives false if something else came first.
    pub async fn open_file(self: &Rc<Self>, path: &str) -> bool {
        let Some(project) = self.project_id() else {
            return false;
        };
        let turn = self.flags.jump.get() + 1;
        self.flags.jump.set(turn);
        let before = self.documents.tabs.selected_page();
        let tab = match self.load_tab(project, path).await {
            Ok(tab) => tab,
            Err(error) => {
                self.report(&error);
                return false;
            }
        };
        // Loading may finish out of order; only the file asked for last comes to the front.
        if self.flags.jump.get() != turn {
            return false;
        }
        // A second click on the file in front leaves the focus in the tree, for its keys.
        if before.as_ref() != Some(&tab.page) {
            self.documents.tabs.set_selected_page(&tab.page);
            if let Some(text) = tab.text() {
                text.view.grab_focus();
            }
        }
        true
    }

    pub fn save_active(self: &Rc<Self>) {
        if let Some(doc) = self.documents.active_text() {
            self.spawn(async move |app| {
                app.save(&doc, true).await;
            });
        }
    }

    // ------------------------------------------------------------ files and folders

    /// Creates a file or folder. The error is meant to be shown next to the name.
    pub async fn create_entry(
        self: &Rc<Self>,
        parent: String,
        name: String,
        folder: bool,
    ) -> Result<()> {
        let Some(project) = self.project_id() else {
            return Ok(());
        };
        self.tree.set_open(&parent, true);
        let path = self
            .background(move |core| core.create_entry(project, &parent, &name, folder))
            .await?;
        self.tree.set_open(&path, folder);
        self.refresh_tree().await;
        if folder {
            self.tree.select(Some(&path));
        } else {
            self.open_file(&path).await;
        }
        Ok(())
    }

    pub async fn rename_entry(self: &Rc<Self>, path: String, name: String) -> Result<()> {
        let Some(project) = self.project_id() else {
            return Ok(());
        };
        if name == base_name(&path) {
            return Ok(());
        }
        let tabs = self.documents.inside(&path);
        self.while_idle(&tabs, async {
            let from = path.clone();
            let target = self
                .background(move |core| core.rename_entry(project, &from, &name))
                .await?;
            self.relocate(&path, &target);
            self.tree.follow_rename(&path, &target);
            self.follow_rename(&path, &target);
            Ok(())
        })
        .await?;
        self.refresh_tree().await;
        Ok(())
    }

    pub async fn trash_entry(self: &Rc<Self>, entry: Entry) {
        let Some(project) = self.project_id() else {
            return;
        };
        let mut unsaved = self.documents.dirty_paths();
        unsaved.retain(|path| is_within(path, &entry.path));
        let what = match entry.kind {
            EntryKind::Folder => "The folder and everything in it",
            _ => "The file",
        };
        let place = match parent_of(&entry.path) {
            "" => "the project",
            folder => folder,
        };
        let lost = if unsaved.is_empty() {
            ""
        } else {
            " Unsaved edits in these files will be lost:"
        };
        let body = format!(
            "{what} will be removed from {place}. You can restore it from the system trash.{lost}"
        );
        let mut question = Question::new(format!("Move {} to the trash?", entry.name), body)
            .answer(false, "Cancel", Look::Plain)
            .answer(true, "Move to trash", Look::Danger);
        question.items = unsaved;
        if self.ask(question).await != Some(true) {
            return;
        }
        let tabs = self.documents.inside(&entry.path);
        let result = self
            .while_idle(&tabs, async {
                let path = entry.path.clone();
                self.background(move |core| core.trash_entry(project, &path))
                    .await?;
                for tab in &tabs {
                    self.force_close(tab);
                }
                Ok(())
            })
            .await;
        if let Err(error) = result {
            self.report(&error);
        }
        self.refresh_tree().await;
    }

    // ------------------------------------------------------------ names for autocomplete

    /// Reads the labels, citations and commands of the project again, in the background.
    pub fn refresh_index(self: &Rc<Self>) {
        let Some(project) = self.project_id() else {
            return;
        };
        if self.flags.indexing.replace(true) {
            return;
        }
        let unsaved: HashMap<_, _> = self
            .documents
            .texts()
            .filter(|doc| doc.0.is_dirty())
            .map(|doc| (doc.0.path(), doc.content()))
            .collect();
        self.spawn(async move |app| {
            let index = app
                .background(move |core| core.index_project(project, &unsaved))
                .await;
            app.flags.indexing.set(false);
            // This is only a convenience, so a failure isn't worth a message.
            if let Ok(index) = index
                && app.project_id() == Some(project)
                && index != **app.index.borrow()
            {
                app.index.replace(Rc::new(index));
                if let Some(doc) = app.documents.active_text() {
                    doc.popup.index_changed();
                }
            }
        });
    }
}
