//! Owns the open files: their text, whether they have unsaved edits, and how they are kept in step
//! with the disk. The rule throughout is that neither the user's edits nor somebody else's change
//! on disk is ever replaced without asking.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use futures_util::lock::Mutex;
use gtk::{gio, glib};

use super::ask::{Look, Question};
use super::fields::Fields;
use super::popup::Popup;
use super::{App, Tone, editor, find::FindBar};
use crate::edits::{self, Edits, Side, Snapshot};
use crate::error::{AppError, Result};
use crate::files::{LineEnding, TextFile};
use crate::latex::locate::{ClickedText, locate};
use crate::paths::{base_name, extension, is_within, moved, parent_of};
use crate::problems::{Problem, Severity};

const AUTOSAVE_DELAY: Duration = Duration::from_millis(1500);
/// Programs often replace a file by deleting and recreating it, so look twice.
const REAPPEAR_DELAY: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Conflict {
    Changed,
    Deleted,
}

pub struct Text {
    project: u64,
    pub buffer: sourceview5::Buffer,
    pub view: sourceview5::View,
    pub find: FindBar,
    pub popup: Popup,
    pub fields: Fields,
    /// The text on disk, as far as we know.
    saved: RefCell<Rc<str>>,
    /// Fingerprint of the file on disk, or `None` when it doesn't exist.
    version: RefCell<Option<String>>,
    pub line_ending: Cell<LineEnding>,
    pub conflict: Cell<Option<Conflict>>,
    /// What the disk held when the conflict was found.
    conflict_version: RefCell<Option<String>>,
    asking: Cell<bool>,
    pub saving: Cell<bool>,
    dirty: Cell<bool>,
    /// Held during disk operations, so that those on one file never overlap.
    disk: Mutex<()>,
    timer: RefCell<Option<glib::SourceId>>,
    edits: RefCell<Edits>,
    /// The text the listed problems are about, or the text on disk when the file was opened.
    compiled: RefCell<Snapshot>,
    /// The text that the PDF was made from: like `compiled`, but of the last success.
    typeset: RefCell<Snapshot>,
    /// The text of the compile that is running, unless the file was opened since it started.
    being_compiled: RefCell<Option<Snapshot>>,
    /// What the marks next to the lines say, by the name of the mark.
    pub messages: RefCell<HashMap<String, String>>,
}

pub struct Picture {
    picture: gtk::Picture,
    caption: gtk::Label,
}

pub enum Content {
    Text(Box<Text>),
    Picture(Picture),
}

pub struct Tab {
    path: RefCell<String>,
    pub page: adw::TabPage,
    pub content: Content,
    pub closed: Cell<bool>,
    /// The user clicked the close button, and the tab bar waits for a decision.
    close_pending: Cell<bool>,
}

impl Tab {
    pub fn path(&self) -> String {
        self.path.borrow().clone()
    }

    pub fn text(&self) -> Option<&Text> {
        match &self.content {
            Content::Text(text) => Some(text),
            Content::Picture(_) => None,
        }
    }

    pub fn is_dirty(&self) -> bool {
        self.text().is_some_and(|text| text.dirty.get())
    }

    /// Shows what kind of file this is, or a dot while it has unsaved edits.
    fn show_icon(&self) {
        let icon = if self.is_dirty() {
            "media-record-symbolic"
        } else {
            file_icon(&self.path.borrow())
        };
        self.page.set_icon(Some(&gio::ThemedIcon::new(icon)));
    }
}

/// A tab that is known to hold text.
#[derive(Clone)]
pub struct TextTab(pub Rc<Tab>, ());

impl std::ops::Deref for TextTab {
    type Target = Text;
    fn deref(&self) -> &Text {
        match &self.0.content {
            Content::Text(text) => text,
            // `TextTab` is only made from tabs with text, in `Documents::texts` and `text_tab`.
            Content::Picture(_) => unreachable!("not a text"),
        }
    }
}

fn text_tab(tab: Rc<Tab>) -> Option<TextTab> {
    tab.text().is_some().then(|| TextTab(tab, ()))
}

pub struct Documents {
    pub tabs: adw::TabView,
    open: RefCell<Vec<Rc<Tab>>>,
    /// The problems of the last compile, for files that are opened later.
    problems: RefCell<Vec<Problem>>,
}

impl Documents {
    pub fn new() -> Self {
        Self {
            tabs: adw::TabView::new(),
            open: RefCell::default(),
            problems: RefCell::default(),
        }
    }

    pub fn all(&self) -> Vec<Rc<Tab>> {
        self.open.borrow().clone()
    }

    pub fn texts(&self) -> impl Iterator<Item = TextTab> {
        self.all().into_iter().filter_map(text_tab)
    }

    pub fn find(&self, path: &str) -> Option<Rc<Tab>> {
        let open = self.open.borrow();
        open.iter().find(|tab| *tab.path.borrow() == path).cloned()
    }

    fn of_page(&self, page: &adw::TabPage) -> Option<Rc<Tab>> {
        let open = self.open.borrow();
        open.iter().find(|tab| tab.page == *page).cloned()
    }

    pub fn active(&self) -> Option<Rc<Tab>> {
        self.of_page(&self.tabs.selected_page()?)
    }

    pub fn active_text(&self) -> Option<TextTab> {
        self.active().and_then(text_tab)
    }

    /// The paths of the open files, in the order of their tabs.
    pub fn paths(&self) -> Vec<String> {
        let mut open = self.all();
        open.sort_by_key(|tab| self.tabs.page_position(&tab.page));
        open.iter().map(|tab| tab.path()).collect()
    }

    pub fn dirty_paths(&self) -> Vec<String> {
        let open = self.open.borrow();
        let dirty = open.iter().filter(|tab| tab.is_dirty());
        dirty.map(|tab| tab.path()).collect()
    }

    pub fn inside(&self, folder: &str) -> Vec<Rc<Tab>> {
        let mut open = self.all();
        open.retain(|tab| is_within(&tab.path.borrow(), folder));
        open
    }

    /// Shows the names on the tabs, with the folder where a name isn't enough.
    fn name_tabs(&self) {
        let open = self.open.borrow();
        let names: Vec<_> = open.iter().map(|tab| tab.path()).collect();
        for (tab, path) in open.iter().zip(&names) {
            let name = base_name(path);
            let same = names.iter().filter(|n| base_name(n) == name).count() > 1;
            tab.page.set_title(&match (same, parent_of(path)) {
                (false, _) => name.to_owned(),
                (true, "") => format!("{name} — top folder"),
                (true, folder) => format!("{name} — {folder}"),
            });
            tab.page.set_tooltip(&glib::markup_escape_text(path));
            tab.show_icon();
        }
    }
}

impl Text {
    /// The text in the editor.
    pub fn content(&self) -> String {
        let (start, end) = self.buffer.bounds();
        self.buffer.text(&start, &end, true).into()
    }

    fn check_dirty(&self) -> bool {
        let dirty = self.version.borrow().is_none() || *self.content() != **self.saved.borrow();
        self.dirty.set(dirty);
        dirty
    }

    fn snapshot(&self) -> Snapshot {
        self.edits.borrow_mut().snapshot(self.content().into())
    }

    fn cancel_timer(&self) {
        if let Some(timer) = self.timer.take() {
            timer.remove();
        }
    }

    /// Where a line of the compiled text is now.
    fn position_of(&self, line: u32) -> usize {
        let compiled = self.compiled.borrow();
        let start = edits::line_start(&compiled.text, line);
        self.edits.borrow().now(&compiled, start, Side::After)
    }

    /// The line the cursor is on, as it was numbered when the PDF was made.
    pub fn typeset_line(&self) -> u32 {
        let typeset = self.typeset.borrow();
        let cursor = usize::try_from(self.buffer.cursor_position()).unwrap_or(0);
        edits::line_at(&typeset.text, self.edits.borrow().then(&typeset, cursor))
    }

    /// Puts the cursor on a line, given as it was numbered when the project was compiled.
    pub fn go_to_line(&self, line: u32) {
        let at = self.position_of(line);
        editor::select(&self.view, at..at);
    }

    /// Puts the cursor on text clicked in the PDF, near a line as it was numbered then.
    pub fn go_to_text(&self, line: u32, clicked: Option<&ClickedText>) {
        // Look for the words in the text the PDF was made from, then follow the edits since.
        let range = {
            let typeset = self.typeset.borrow();
            let found = locate(&typeset.text, line, clicked);
            let edits = self.edits.borrow();
            let start = edits.now(&typeset, found.start, Side::After);
            start..edits.now(&typeset, found.end, Side::Before).max(start)
        };
        editor::select(&self.view, range);
    }

    /// Marks the lines with errors and warnings.
    fn mark_problems(&self, path: &str, problems: &[Problem]) {
        editor::clear_marks(self);
        for problem in problems {
            if problem.file.as_deref() == Some(path)
                && problem.severity != Severity::Layout
                && let Some(line) = problem.line
            {
                editor::mark_line(self, self.position_of(line), problem);
            }
        }
    }

    /// Brings the text in line with the file on disk, as one step that can be undone.
    fn adopt(&self, file: &TextFile) {
        let before = self.content();
        *self.saved.borrow_mut() = file.content.as_str().into();
        *self.version.borrow_mut() = Some(file.version.clone());
        self.line_ending.set(file.line_ending);
        self.conflict.set(None);
        if before != file.content {
            // Replace only the part that differs, so the cursor and scroll position stay put.
            let old: Vec<char> = before.chars().collect();
            let new: Vec<char> = file.content.chars().collect();
            let same = |(a, b): &(&char, &char)| a == b;
            let start = old.iter().zip(&new).take_while(same).count();
            let end = old[start..]
                .iter()
                .rev()
                .zip(new[start..].iter().rev())
                .take_while(same)
                .count();
            let insert: String = new[start..new.len() - end].iter().collect();
            editor::replace(&self.buffer, start..old.len() - end, &insert);
        }
        self.cancel_timer();
    }
}

/// How an attempt to save ended.
enum Saved {
    Done,
    Failed,
    /// There is a conflict the user knows about.
    Conflict,
    /// The file on disk isn't the one that was opened.
    Outdated,
}

impl App {
    pub fn connect_documents(self: &Rc<Self>) {
        let tabs = &self.documents.tabs;
        tabs.connect_close_page({
            let app = self.clone();
            move |_, page| {
                let Some(tab) = app.documents.of_page(page) else {
                    return glib::Propagation::Proceed;
                };
                if tab.closed.get() {
                    return glib::Propagation::Proceed;
                }
                tab.close_pending.set(true);
                app.spawn(async move |app| app.close_tab(&tab).await);
                glib::Propagation::Stop
            }
        });
        tabs.connect_selected_page_notify({
            let app = self.clone();
            move |_| {
                app.show_active_tab();
                app.save_session();
            }
        });
        tabs.connect_page_reordered({
            let app = self.clone();
            move |_, _, _| app.save_session()
        });
        // The style manager lives as long as the app does.
        adw::StyleManager::default().connect_dark_notify({
            let app = Rc::downgrade(self);
            move |_| {
                for doc in app.upgrade().iter().flat_map(|app| app.documents.texts()) {
                    editor::follow_theme(&doc.buffer);
                }
            }
        });
    }

    /// Opens a file in a tab, without showing the tab.
    pub async fn load_tab(self: &Rc<Self>, project: u64, path: &str) -> Result<Rc<Tab>> {
        if let Some(tab) = self.documents.find(path) {
            return Ok(tab);
        }
        let name = path.to_owned();
        let content = if is_image(path) {
            let read = self.background(move |core| core.read_image(project, &name));
            let picture = Picture::new();
            picture.show(path, read.await);
            Content::Picture(picture)
        } else {
            let read = self.background(move |core| core.read_text(project, &name));
            Content::Text(Box::new(self.new_text(project, path, read.await?)))
        };
        if self.project_id() != Some(project) {
            return Err(AppError::StaleProject);
        }
        // Another request for the same file may have been faster.
        if let Some(tab) = self.documents.find(path) {
            return Ok(tab);
        }
        let child: gtk::Widget = match &content {
            Content::Text(text) => editor::layout(text).upcast(),
            Content::Picture(picture) => picture.layout().upcast(),
        };
        let page = self.documents.tabs.append(&child);
        let tab = Rc::new(Tab {
            path: RefCell::new(path.to_owned()),
            page,
            content,
            closed: Cell::new(false),
            close_pending: Cell::new(false),
        });
        self.documents.open.borrow_mut().push(tab.clone());
        self.documents.name_tabs();
        if let Some(text) = text_tab(tab.clone()) {
            self.connect_text(&text);
            text.mark_problems(path, &self.documents.problems.borrow());
            // Only prepares autocomplete, which tries again when it is used.
            self.refresh_index();
        }
        self.show_active_tab();
        self.save_session();
        Ok(tab)
    }

    fn new_text(&self, project: u64, path: &str, file: TextFile) -> Text {
        let (buffer, view) = editor::create(path, &file.content);
        editor::set_wrap(&view, self.settings.borrow().line_wrap);
        let saved: Rc<str> = file.content.into();
        let mut edits = Edits::default();
        let on_disk = edits.snapshot(saved.clone());
        Text {
            project,
            find: FindBar::new(&view, true),
            fields: Fields::default(),
            popup: Popup::new(&view, editor::is_latex(path)),
            buffer,
            view,
            saved: RefCell::new(saved),
            version: RefCell::new(Some(file.version)),
            line_ending: Cell::new(file.line_ending),
            conflict: Cell::new(None),
            conflict_version: RefCell::new(None),
            asking: Cell::new(false),
            saving: Cell::new(false),
            dirty: Cell::new(false),
            disk: Mutex::default(),
            timer: RefCell::default(),
            edits: RefCell::new(edits),
            compiled: RefCell::new(on_disk.clone()),
            typeset: RefCell::new(on_disk),
            being_compiled: RefCell::new(None),
            messages: RefCell::default(),
        }
    }

    fn connect_text(self: &Rc<Self>, doc: &TextTab) {
        doc.buffer.connect_insert_text({
            let doc = Rc::downgrade(&doc.0);
            move |_, at, text| {
                if let Some(text_doc) = doc.upgrade().and_then(text_tab) {
                    let at = usize::try_from(at.offset()).unwrap_or(0);
                    let mut edits = text_doc.edits.borrow_mut();
                    edits.inserted(at, text.chars().count());
                }
            }
        });
        doc.buffer.connect_delete_range({
            let doc = Rc::downgrade(&doc.0);
            move |_, from, to| {
                if let Some(text_doc) = doc.upgrade().and_then(text_tab) {
                    let (from, to) = (
                        from.offset().min(to.offset()),
                        from.offset().max(to.offset()),
                    );
                    let length = usize::try_from(to - from).unwrap_or(0);
                    let mut edits = text_doc.edits.borrow_mut();
                    edits.removed(usize::try_from(from).unwrap_or(0), length);
                }
            }
        });
        doc.buffer.connect_changed({
            let (app, doc) = (self.clone(), Rc::downgrade(&doc.0));
            move |_| {
                if let Some(doc) = doc.upgrade().and_then(text_tab) {
                    doc.check_dirty();
                    app.publish(&doc);
                    app.schedule_autosave(&doc);
                }
            }
        });
        doc.buffer.connect_cursor_position_notify({
            let app = self.clone();
            move |_| app.show_cursor()
        });
        editor::connect(self, doc);
    }

    /// Shows whether a file has unsaved edits.
    fn publish(self: &Rc<Self>, doc: &TextTab) {
        if doc.0.closed.get() {
            return;
        }
        doc.0.show_icon();
        self.show_file_state();
    }

    fn schedule_autosave(self: &Rc<Self>, doc: &TextTab) {
        doc.cancel_timer();
        let wanted = self.settings.borrow().autosave
            && !doc.0.closed.get()
            && doc.conflict.get().is_none()
            && doc.dirty.get();
        if !wanted {
            return;
        }
        let (app, target) = (self.clone(), doc.clone());
        let timer = glib::timeout_add_local_once(AUTOSAVE_DELAY, move || {
            target.timer.take();
            app.spawn(async move |app| {
                app.save(&target, false).await;
            });
        });
        *doc.timer.borrow_mut() = Some(timer);
    }

    pub fn autosave_all(self: &Rc<Self>) {
        for doc in self.documents.texts() {
            self.schedule_autosave(&doc);
        }
    }

    // ------------------------------------------------------------ compiling

    /// Remembers the current texts, because the results will be about these.
    pub fn compile_started(&self) {
        for doc in self.documents.texts() {
            let snapshot = doc.snapshot();
            *doc.being_compiled.borrow_mut() = Some(snapshot);
        }
    }

    /// Marks the lines with errors and warnings in every open file.
    pub fn compile_ended(&self, found: Vec<Problem>, succeeded: bool) {
        for doc in self.documents.texts() {
            if let Some(snapshot) = doc.being_compiled.take() {
                *doc.compiled.borrow_mut() = snapshot;
            }
            if succeeded {
                *doc.typeset.borrow_mut() = doc.compiled.borrow().clone();
            }
            {
                let in_use = [&*doc.compiled.borrow(), &*doc.typeset.borrow()];
                doc.edits.borrow_mut().forget_before(in_use.into_iter());
            }
            doc.mark_problems(&doc.0.path(), &found);
        }
        *self.documents.problems.borrow_mut() = found;
    }

    // ------------------------------------------------------------ saving

    /// Saves one file. Gives true when the disk holds the current text. A manual save may ask the
    /// user about a conflict; an autosave leaves an open conflict alone.
    pub async fn save(self: &Rc<Self>, doc: &TextTab, manual: bool) -> bool {
        loop {
            match self.try_save(doc).await {
                Saved::Done => return true,
                Saved::Failed => return false,
                Saved::Conflict => return manual && self.resolve_conflict(doc).await,
                Saved::Outdated => {
                    // The check may settle it, for example when the disk already has the same
                    // text. If the file can't be read at all, stop: the user has been told, and
                    // trying again would never end.
                    if !self.check_disk(doc, false).await {
                        return false;
                    }
                    if doc.conflict.get().is_some() {
                        return Box::pin(self.resolve_conflict(doc)).await;
                    }
                }
            }
        }
    }

    async fn try_save(self: &Rc<Self>, doc: &TextTab) -> Saved {
        doc.cancel_timer();
        let _disk = doc.disk.lock().await;
        if doc.0.closed.get() {
            return Saved::Done;
        }
        if doc.conflict.get().is_some() {
            return Saved::Conflict;
        }
        if !doc.check_dirty() {
            self.publish(doc);
            return Saved::Done;
        }
        let content = doc.content();
        let (project, path, ending) = (doc.project, doc.0.path(), doc.line_ending.get());
        let expected = doc.version.borrow().clone();
        doc.saving.set(true);
        self.show_file_state();
        let text = content.clone();
        let result = self
            .background(move |core| {
                core.write_text(project, &path, &text, ending, expected.as_deref())
            })
            .await;
        doc.saving.set(false);
        let saved = match result {
            Ok(version) => {
                *doc.version.borrow_mut() = Some(version);
                *doc.saved.borrow_mut() = content.into();
                Saved::Done
            }
            Err(AppError::Conflict(_)) => Saved::Outdated,
            Err(error) => {
                self.report(&error);
                Saved::Failed
            }
        };
        doc.check_dirty();
        self.publish(doc);
        if matches!(saved, Saved::Done) {
            self.schedule_autosave(doc);
            self.file_saved();
        }
        saved
    }

    /// Saves everything with unsaved edits, one at a time so that questions don't pile up.
    pub async fn save_all(self: &Rc<Self>, manual: bool) -> bool {
        let mut all = true;
        for doc in self.documents.texts() {
            if doc.dirty.get() {
                all &= self.save(&doc, manual).await;
            }
        }
        all
    }

    /// Compares a document with the disk after another program may have changed the file. Gives
    /// false when the file exists but can't be read.
    pub async fn check_disk(self: &Rc<Self>, doc: &TextTab, ask: bool) -> bool {
        let mut removed = false;
        let news;
        {
            let _disk = doc.disk.lock().await;
            let file = match self.read_twice(doc).await {
                Ok(file) => file,
                Err(error) => {
                    if !doc.0.closed.get() {
                        self.report(&error);
                    }
                    return false;
                }
            };
            // Everything below runs without pausing, so typing can't slip in between.
            if doc.0.closed.get() {
                return true;
            }
            let dirty = doc.check_dirty();
            let known = (doc.conflict.get(), doc.conflict_version.borrow().clone());
            match file {
                None if doc.version.borrow().is_none() && doc.conflict.get().is_none() => {
                    return true;
                }
                None if !dirty && doc.conflict.get().is_none() => removed = true,
                None => {
                    doc.conflict.set(Some(Conflict::Deleted));
                    doc.conflict_version.take();
                }
                Some(file) if Some(&file.version) == doc.version.borrow().as_ref() => {
                    doc.conflict.set(None);
                }
                Some(file) if !dirty || doc.content() == file.content => doc.adopt(&file),
                Some(file) => {
                    doc.conflict.set(Some(Conflict::Changed));
                    *doc.conflict_version.borrow_mut() = Some(file.version);
                }
            }
            doc.check_dirty();
            // After "Decide later", the question only comes back when the file changes again.
            news = known != (doc.conflict.get(), doc.conflict_version.borrow().clone());
            self.publish(doc);
        }
        if removed {
            self.force_close(&doc.0);
            let path = doc.0.path();
            let name = base_name(&path);
            let text = format!("{name} was deleted outside this app, so its tab was closed.");
            self.notify(Tone::Info, &text);
        } else if doc.conflict.get().is_some() {
            if ask && news {
                Box::pin(self.resolve_conflict(doc)).await;
            }
        } else {
            self.schedule_autosave(doc);
        }
        true
    }

    /// Reads a file. Gives `None` when it is gone, and doesn't come back in a moment.
    async fn read_twice(&self, doc: &TextTab) -> Result<Option<TextFile>> {
        for last in [false, true] {
            let (project, path) = (doc.project, doc.0.path());
            match self
                .background(move |core| core.read_text(project, &path))
                .await
            {
                Ok(file) => return Ok(Some(file)),
                Err(AppError::NotFound(_)) if last => {}
                Err(AppError::NotFound(_)) => glib::timeout_future(REAPPEAR_DELAY).await,
                Err(error) => return Err(error),
            }
        }
        Ok(None)
    }

    /// Asks which version to keep. Gives true when the disk and the editor agree again.
    pub async fn resolve_conflict(self: &Rc<Self>, doc: &TextTab) -> bool {
        #[derive(Clone, PartialEq)]
        enum Keep {
            Later,
            Disk,
            Mine,
        }
        let Some(conflict) = doc.conflict.get() else {
            return false;
        };
        if doc.asking.replace(true) {
            return false;
        }
        let path = doc.0.path();
        let name = base_name(&path);
        let deleted = conflict == Conflict::Deleted;
        let question = if deleted {
            Question::new(
                format!("{name} was deleted"),
                "Another program deleted this file, but you have unsaved edits in it.",
            )
            .answer(Keep::Later, "Decide later", Look::Plain)
            .answer(Keep::Disk, "Discard my edits", Look::Plain)
            .answer(Keep::Mine, "Save my version again", Look::Suggested)
        } else {
            Question::new(
                format!("{name} changed on disk"),
                "Another program changed this file while you had unsaved edits. Which version do \
                 you want to keep?",
            )
            .answer(Keep::Later, "Decide later", Look::Plain)
            .answer(Keep::Disk, "Use the version on disk", Look::Plain)
            .answer(Keep::Mine, "Keep my version", Look::Suggested)
        };
        let choice = self.ask(question).await;
        doc.asking.set(false);
        if doc.0.closed.get() {
            return false;
        }
        match choice {
            None | Some(Keep::Later) => false,
            Some(Keep::Mine) => {
                // Only the version the user was asked about is replaced. If the file changed yet
                // again in the meantime, the save fails and the question comes back.
                let version = doc.conflict_version.borrow().clone();
                *doc.version.borrow_mut() = version;
                doc.conflict.set(None);
                doc.check_dirty();
                self.publish(doc);
                Box::pin(self.save(doc, true)).await
            }
            Some(Keep::Disk) if deleted => {
                self.force_close(&doc.0);
                true
            }
            Some(Keep::Disk) => {
                let _disk = doc.disk.lock().await;
                let (project, path) = (doc.project, doc.0.path());
                let read = self.background(move |core| core.read_text(project, &path));
                match read.await {
                    Ok(file) => {
                        doc.adopt(&file);
                        doc.check_dirty();
                        self.publish(doc);
                        true
                    }
                    Err(error) => {
                        self.report(&error);
                        false
                    }
                }
            }
        }
    }

    // ------------------------------------------------------------ closing and renaming

    /// Closes a tab, after asking about unsaved edits.
    pub async fn close_tab(self: &Rc<Self>, tab: &Rc<Tab>) {
        if let Some(doc) = text_tab(tab.clone()) {
            if doc.dirty.get() && self.settings.borrow().autosave {
                self.save(&doc, false).await;
            }
            if doc.dirty.get() && !tab.closed.get() && !self.may_close(&doc).await {
                if tab.close_pending.replace(false) {
                    self.documents.tabs.close_page_finish(&tab.page, false);
                }
                return;
            }
        }
        self.force_close(tab);
    }

    async fn may_close(self: &Rc<Self>, doc: &TextTab) -> bool {
        let path = doc.0.path();
        let question = Question::new(
            format!("Save changes to {}?", base_name(&path)),
            "Edits you don't save will be lost.",
        )
        .answer(None, "Cancel", Look::Plain)
        .answer(Some(false), "Don't save", Look::Danger)
        .answer(Some(true), "Save", Look::Suggested);
        match self.ask(question).await.flatten() {
            None => false,
            Some(false) => true,
            Some(true) => self.save(doc, true).await,
        }
    }

    /// Closes a tab without saving.
    pub fn force_close(self: &Rc<Self>, tab: &Rc<Tab>) {
        if tab.closed.replace(true) {
            return;
        }
        if let Some(text) = tab.text() {
            text.cancel_timer();
            text.popup.close();
        }
        self.documents
            .open
            .borrow_mut()
            .retain(|other| !Rc::ptr_eq(other, tab));
        if tab.close_pending.get() {
            self.documents.tabs.close_page_finish(&tab.page, true);
        } else {
            self.documents.tabs.close_page(&tab.page);
        }
        self.documents.name_tabs();
        self.show_active_tab();
        self.save_session();
    }

    /// Follows a renamed file or folder.
    pub fn relocate(self: &Rc<Self>, from: &str, to: &str) {
        for tab in self.documents.inside(from) {
            let path = moved(&tab.path.borrow(), from, to);
            *tab.path.borrow_mut() = path;
        }
        for problem in &mut *self.documents.problems.borrow_mut() {
            problem.file = problem.file.as_deref().map(|file| moved(file, from, to));
        }
        self.documents.name_tabs();
        self.show_active_tab();
        self.save_session();
    }

    /// Runs an operation that renames or deletes files while none of the tabs is being saved.
    /// Without this, an autosave could recreate a file under its old name.
    pub async fn while_idle<T>(&self, tabs: &[Rc<Tab>], operation: impl Future<Output = T>) -> T {
        let mut held = Vec::new();
        for text in tabs.iter().filter_map(|tab| tab.text()) {
            held.push(text.disk.lock().await);
        }
        operation.await
    }

    /// Loads a picture again after it changed on disk.
    pub async fn reload_picture(&self, tab: &Rc<Tab>) {
        let (Content::Picture(picture), Some(project)) = (&tab.content, self.project_id()) else {
            return;
        };
        let path = tab.path();
        let name = path.clone();
        let read = self.background(move |core| core.read_image(project, &name));
        picture.show(&path, read.await);
    }
}

pub fn is_image(path: &str) -> bool {
    ["png", "jpg", "jpeg", "gif", "webp", "svg", "bmp"].contains(&extension(path).as_str())
}

/// The icon that stands for a kind of file.
pub fn file_icon(path: &str) -> &'static str {
    match extension(path).as_str() {
        "tex" | "ltx" | "tikz" | "pgf" => "texdesk-tex",
        "bib" | "bbl" | "bst" => "texdesk-bibliography",
        "sty" | "cls" | "def" | "dtx" | "bbx" | "cbx" => "texdesk-style",
        "pdf" => "texdesk-pdf",
        _ if is_image(path) => "texdesk-image",
        _ => "texdesk-text",
    }
}

impl Picture {
    fn new() -> Self {
        let picture = gtk::Picture::builder()
            .can_shrink(true)
            .vexpand(true)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .build();
        let caption = gtk::Label::builder().wrap(true).build();
        caption.add_css_class("dim-label");
        Self { picture, caption }
    }

    fn layout(&self) -> gtk::Box {
        let column = gtk::Box::new(gtk::Orientation::Vertical, 12);
        column.add_css_class("picture");
        column.append(&self.picture);
        column.append(&self.caption);
        column
    }

    fn show(&self, path: &str, read: Result<Vec<u8>>) {
        let name = base_name(path);
        let texture = read.and_then(|bytes| {
            gtk::gdk::Texture::from_bytes(&glib::Bytes::from_owned(bytes))
                .map_err(|_| AppError::NotAnImage(name.to_owned()))
        });
        match texture {
            Ok(texture) => {
                let size = format!("{} × {} px", texture.width(), texture.height());
                self.picture.set_paintable(Some(&texture));
                self.picture.set_alternative_text(Some(name));
                self.caption.set_label(&size);
            }
            Err(error) => {
                self.picture.set_paintable(gtk::gdk::Paintable::NONE);
                self.caption.set_label(&error.to_string());
            }
        }
    }
}
