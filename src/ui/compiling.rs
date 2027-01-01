//! Compiling the project, and jumping between the source and the PDF.

use std::path::Path;
use std::rc::Rc;
use std::time::Instant;

use gtk::prelude::*;

use super::ask::{Look, Question};
use super::pdf::Picked;
use super::{App, Tone};
use crate::compile::{CompileResult, InstallCommand, Outcome};
use crate::error::Result;
use crate::paths::{is_within, moved};
use crate::problems::Problem;
use crate::project::ProjectConfig;
use crate::snap;
use crate::state::{self, ProjectSetup};

impl App {
    /// Forgets everything about the previous project.
    pub fn forget_compile(self: &Rc<Self>) {
        self.flags.compile_queued.set(false);
        self.flags.jump.set(0);
        self.compiling.take();
        self.setup.take();
        self.compile_ended(Vec::new(), false);
        self.pdf.clear();
        self.show_problems();
    }

    /// Finds the files that could be compiled again, as some may have been added or edited.
    pub async fn refresh_setup(self: &Rc<Self>) -> Option<ProjectSetup> {
        let project = self.project_id()?;
        let loaded = self.background(move |core| core.load_setup(project)).await;
        if self.project_id() != Some(project) {
            return None;
        }
        match loaded {
            Ok(setup) => {
                let main = setup.main_file().map(str::to_owned);
                let is_new = self.setup.borrow().is_none() || self.main_file() != main;
                *self.setup.borrow_mut() = Some(setup.clone());
                self.show_setup();
                if is_new {
                    self.show_pdf().await;
                }
                Some(setup)
            }
            Err(error) => {
                self.report(&error);
                None
            }
        }
    }

    /// Changes the project's settings and saves them. Gives false when that didn't work.
    async fn save_config(self: &Rc<Self>, change: impl Fn(&mut ProjectConfig)) -> bool {
        let Some(project) = self.project_id() else {
            return false;
        };
        let Some(mut config) = self.setup.borrow().as_ref().map(|s| s.config.clone()) else {
            return false;
        };
        change(&mut config);
        let saved = self
            .background(move |core| core.save_config(project, &config))
            .await;
        if let Err(error) = &saved {
            self.report(error);
        }
        if self.project_id() != Some(project) {
            return false;
        }
        let main = self.main_file();
        if saved.is_ok()
            && let Some(setup) = &mut *self.setup.borrow_mut()
        {
            change(&mut setup.config);
        }
        // Also after a failure, so that the controls show what is really set.
        self.show_setup();
        if self.main_file() != main {
            // The last result was about the other document.
            self.compiling.borrow_mut().last = None;
            self.show_problems();
            self.show_pdf().await;
        }
        saved.is_ok()
    }

    pub fn change_config(self: &Rc<Self>, change: impl Fn(&mut ProjectConfig) + 'static) {
        self.spawn(async move |app| {
            app.save_config(change).await;
        });
    }

    pub async fn set_shell_escape(self: &Rc<Self>, on: bool) {
        if on {
            let question = Question::new(
                "Allow this project to run programs?",
                "With shell escape on, compiling lets the document and its .latexmkrc run any \
                 program with your permissions. Some packages, such as minted, need this. Only \
                 allow it for projects you trust.",
            )
            .answer(true, "Allow for this project", Look::Danger)
            .answer(false, "Keep it off", Look::Suggested);
            if self.ask(question).await != Some(true) {
                self.show_setup();
                return;
            }
        }
        self.save_config(|config| config.shell_escape = on).await;
    }

    /// Keeps the main file and the list of problems right when something is renamed.
    pub fn follow_rename(self: &Rc<Self>, from: &str, to: &str) {
        let last = self.compiling.borrow().last.clone();
        if let Some(last) = last {
            let mut problems = last.problems.clone();
            for problem in &mut problems {
                problem.file = problem.file.as_deref().map(|file| moved(file, from, to));
            }
            self.problems.set_problems(&problems);
        }
        let main = self
            .setup
            .borrow()
            .as_ref()
            .and_then(|s| s.config.main_file.clone());
        if let Some(main) = main.filter(|main| is_within(main, from)) {
            let main = moved(&main, from, to);
            self.change_config(move |config| config.main_file = Some(main.clone()));
        } else {
            self.spawn(|app| async move {
                app.refresh_setup().await;
            });
        }
    }

    /// Finds out what to compile while `open` is the file in front, asking the user if it isn't
    /// clear. The PDF and the problems shown are those of that document from then on.
    async fn choose_document(self: &Rc<Self>, open: Option<&str>, may_ask: bool) -> Option<String> {
        let setup = self.refresh_setup().await?;
        if let Some(file) = setup.file_to_compile(open) {
            let file = file.to_owned();
            return self.switch_document(&setup, file).await;
        }
        if !may_ask {
            return None;
        }
        if setup.candidates.is_empty() {
            let text = "There is nothing to compile: no .tex file here has a \\documentclass line.";
            self.notify(Tone::Error, text);
            return None;
        }
        let mut question = Question::new(
            "Which document do you want to compile?",
            "To compile another one later, open it and press Compile.",
        );
        question.list = true;
        for file in &setup.candidates {
            question = question.answer(Some(file.clone()), file, Look::Plain);
        }
        let choice = self
            .ask(question.answer(None, "Cancel", Look::Plain))
            .await??;
        self.switch_document(&setup, choice).await
    }

    async fn switch_document(
        self: &Rc<Self>,
        setup: &ProjectSetup,
        file: String,
    ) -> Option<String> {
        if setup.main_file() == Some(&file) {
            return Some(file);
        }
        let saved = self.save_config(|config| config.main_file = Some(file.clone()));
        saved.await.then_some(file)
    }

    /// A file was written to the disk.
    pub fn file_saved(self: &Rc<Self>) {
        if self.settings.borrow().compile_on_save && !self.flags.saving_for_compile.get() {
            self.compile_soon(false);
        }
    }

    /// Saves everything and compiles. An automatic compile (`manual` is false) asks nothing.
    /// If one is already running, another follows it, so that the latest edits always count.
    pub fn compile_soon(self: &Rc<Self>, manual: bool) {
        let Some(project) = self.project_id() else {
            return;
        };
        if self.flags.compile_running.replace(true) {
            self.flags.compile_queued.set(true);
            return;
        }
        self.spawn(async move |app| {
            if let Err(error) = app.compile(project, manual).await
                && app.project_id() == Some(project)
            {
                app.compiling.take();
                app.report(&error);
                app.show_problems();
            }
            app.flags.compile_running.set(false);
            if app.flags.compile_queued.replace(false) {
                app.compile_soon(false);
            }
        });
    }

    async fn compile(self: &Rc<Self>, project: u64, manual: bool) -> Result<()> {
        // Now, as the user may go to another tab before everything is saved.
        let open = self.documents.active().map(|tab| tab.path());
        self.flags.saving_for_compile.set(true);
        let saved = self.save_all(manual).await;
        self.flags.saving_for_compile.set(false);
        if !saved {
            if manual {
                let text = "Not compiled, because not every file could be saved.";
                self.notify(Tone::Error, text);
            }
            return Ok(());
        }
        self.compile_started();
        let Some(main) = self.choose_document(open.as_deref(), manual).await else {
            return Ok(());
        };
        if self.project_id() != Some(project) {
            return Ok(());
        }
        self.compiling.borrow_mut().since = Some(Instant::now());
        self.show_compiling();
        let result = self
            .long_background(move |core| core.compile(project, main))
            .await?;
        if self.project_id() != Some(project) {
            return Ok(());
        }
        let result = Rc::new(result);
        *self.compiling.borrow_mut() = super::Compiling {
            since: None,
            last: Some(result.clone()),
        };
        let succeeded = result.outcome == Outcome::Succeeded;
        self.compile_ended(result.problems.clone(), succeeded);
        self.show_problems();
        match &result.outcome {
            Outcome::Succeeded => self.show_pdf().await,
            // Compiling after every save fails all the time while typing, so that stays quiet.
            Outcome::Failed { .. } if manual => self.open_problems(),
            Outcome::MissingTools { tools, install } => {
                self.explain_missing_tools(tools, install);
            }
            Outcome::Failed { .. } | Outcome::Stopped => {}
        }
        Ok(())
    }

    /// Shows the outcome of the last compile everywhere.
    fn show_problems(self: &Rc<Self>) {
        let last: Option<Rc<CompileResult>> = self.compiling.borrow().last.clone();
        self.problems.set_result(last.clone());
        self.pdf
            .set_failed(last.is_some_and(|last| matches!(last.outcome, Outcome::Failed { .. })));
        self.show_compiling();
        self.show_log();
    }

    pub fn open_problems(self: &Rc<Self>) {
        self.problems.show_list();
        self.change_settings(|settings| settings.show_problems = true);
    }

    fn explain_missing_tools(self: &Rc<Self>, tools: &[&str], install: &[InstallCommand]) {
        let verb = if tools.len() == 1 { "is" } else { "are" };
        let mut question = Question::new(
            format!("{} {verb} not installed", tools.join(" and ")),
            "Compiling needs a TeX system. Run the command for your Linux distribution in a \
             terminal, then compile again.",
        )
        .answer((), "Close", Look::Suggested);
        if snap::inside() {
            // It brings its own, which the commands wouldn't put back.
            question.body = "A part of this app is missing. Install it again from the app \
                             store, then compile again."
                .to_owned();
        } else {
            question.commands = install.to_vec();
        }
        self.spawn(async move |app| {
            app.ask(question).await;
        });
    }

    pub fn stop_compiling(&self) {
        self.flags.compile_queued.set(false);
        self.core.stop_compile();
    }

    /// Loads the PDF of the main file, or says that there is none.
    pub async fn show_pdf(self: &Rc<Self>) {
        let (Some(project), Some(main)) = (self.project(), self.main_file()) else {
            self.pdf.show_nothing();
            return;
        };
        let turn = self.pdf.start_loading(&format!("{}/{main}", project.path));
        let id = project.id;
        let read = self.background(move |core| core.read_pdf(id, &main)).await;
        if !self.pdf.is_current(turn) {
            return;
        }
        let shown = match read {
            Ok(Some(bytes)) => self.pdf.load(bytes),
            Ok(None) => {
                self.pdf.show_nothing();
                Ok(())
            }
            Err(error) => Err(error.to_string()),
        };
        if let Err(error) = shown
            && self.project_id() == Some(id)
        {
            self.pdf.keep_or_show_nothing();
            self.notify(Tone::Error, &format!("The PDF could not be shown: {error}"));
        }
    }

    pub fn export_pdf(self: &Rc<Self>) {
        let (Some(project), Some(main)) = (self.project(), self.main_file()) else {
            return;
        };
        self.spawn(async move |app| {
            let id = project.id;
            let file = main.clone();
            // Read it now, so that the copy is of the PDF the user is looking at.
            let bytes = match app.background(move |core| core.read_pdf(id, &file)).await {
                Ok(Some(bytes)) => bytes,
                Ok(None) => return,
                Err(error) => return app.report(&error),
            };
            let chooser = gtk::FileChooserNative::new(
                Some("Export PDF"),
                Some(&app.window.root),
                gtk::FileChooserAction::Save,
                Some("Export"),
                None,
            );
            chooser.set_modal(true);
            let name = Path::new(&main).with_extension("pdf");
            if let Some(name) = name.file_name() {
                chooser.set_current_name(&name.to_string_lossy());
            }
            if let Some(folder) = app.core.usual_folder() {
                let _ = chooser.set_current_folder(Some(&gtk::gio::File::for_path(folder)));
            }
            let answer = chooser.run_future().await;
            let target = chooser.file().and_then(|file| file.path());
            chooser.destroy();
            let Some(target) = target.filter(|_| answer == gtk::ResponseType::Accept) else {
                return;
            };
            let shown = crate::snap::name_to_show(&target);
            match app
                .background(move |_| state::export_pdf(&bytes, &target))
                .await
            {
                Ok(()) => app.notify(Tone::Info, &format!("Saved a copy as {shown}")),
                Err(error) => app.report(&error),
            }
        });
    }

    /// Opens the file a problem is in and puts the cursor on its line.
    pub fn go_to_problem(self: &Rc<Self>, problem: &Problem) {
        let (Some(file), line) = (problem.file.clone(), problem.line) else {
            return;
        };
        self.spawn(async move |app| {
            if app.open_file(&file).await
                && let Some(line) = line
                && let Some(doc) = app.documents.active_text()
            {
                doc.go_to_line(line);
            }
        });
    }

    /// Shows the text at the cursor in the PDF.
    pub fn show_in_pdf(self: &Rc<Self>) {
        let (Some(project), Some(doc)) = (self.project_id(), self.documents.active_text()) else {
            return;
        };
        let Some(main) = self.main_file() else {
            self.notify(Tone::Info, "Compile the project first.");
            return;
        };
        let turn = self.flags.jump.get() + 1;
        self.flags.jump.set(turn);
        let (path, line) = (doc.0.path(), doc.typeset_line());
        self.spawn(async move |app| {
            let found = app
                .background(move |core| core.find_in_pdf(project, &main, &path, line))
                .await;
            if app.flags.jump.get() != turn || app.project_id() != Some(project) {
                return;
            }
            match found {
                Ok(Some(spot)) => {
                    app.pdf.reveal(spot);
                    app.change_settings(|settings| settings.show_pdf = true);
                }
                Ok(None) => {
                    let text =
                        "Nothing in the PDF comes from here. If the text is new, compile first.";
                    app.notify(Tone::Info, text);
                }
                Err(error) => app.report(&error),
            }
        });
    }

    /// Puts the cursor on the text that was clicked in the PDF.
    pub fn show_in_editor(self: &Rc<Self>, picked: Picked) {
        let (Some(project), Some(main)) = (self.project_id(), self.main_file()) else {
            return;
        };
        let turn = self.flags.jump.get() + 1;
        self.flags.jump.set(turn);
        self.spawn(async move |app| {
            let Picked { page, x, y, text } = picked;
            let found = app
                .background(move |core| core.find_source(project, &main, page, x, y))
                .await;
            if app.flags.jump.get() != turn || app.project_id() != Some(project) {
                return;
            }
            match found {
                Ok(Some(source)) => {
                    if app.open_file(&source.file).await
                        && let Some(doc) = app.documents.active_text()
                    {
                        doc.go_to_text(source.line, text.as_ref());
                    }
                }
                Ok(None) => {
                    let text = "This part of the PDF is made by LaTeX, not by a line in one of \
                                your files.";
                    app.notify(Tone::Info, text);
                }
                Err(error) => app.report(&error),
            }
        });
    }
}
