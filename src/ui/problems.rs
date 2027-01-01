//! The panel below the editor: the problems of the last compile, and the raw log.

use std::cell::RefCell;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gio, glib, pango};

use super::find::FindBar;
use super::{App, editor, icon_button};
use crate::compile::{CompileResult, Outcome};
use crate::problems::{MAX_PROBLEMS, Problem, Severity};

const KINDS: [(Severity, &str, &str, &str); 3] = [
    (Severity::Error, "Errors", "dialog-error-symbolic", "error"),
    (
        Severity::Warning,
        "Warnings",
        "dialog-warning-symbolic",
        "warning",
    ),
    (
        Severity::Layout,
        "Layout",
        "format-justify-fill-symbolic",
        "dim-label",
    ),
];
const LIST: &str = "list";
const LOG: &str = "log";

pub struct ProblemsPanel {
    pub root: gtk::Box,
    list_button: gtk::ToggleButton,
    log_button: gtk::ToggleButton,
    /// Shows and hides one kind of problem each, in the order of `KINDS`.
    kinds: [(gtk::ToggleButton, gtk::Label); 3],
    close: gtk::Button,
    pages: gtk::Stack,
    note: gtk::Label,
    list: gtk::ListView,
    model: gio::ListStore,
    log: sourceview5::View,
    log_find: FindBar,
    result: RefCell<Option<Rc<CompileResult>>>,
    problems: RefCell<Vec<Problem>>,
}

impl ProblemsPanel {
    pub fn new() -> Self {
        let model = gio::ListStore::new::<glib::BoxedAnyObject>();
        let list = gtk::ListView::new(
            Some(gtk::NoSelection::new(Some(model.clone()))),
            Some(problem_rows()),
        );
        list.set_single_click_activate(true);
        list.add_css_class("problems");
        super::name_for_screen_readers(&list, "Problems");

        let buffer = sourceview5::Buffer::new(None);
        editor::follow_theme(&buffer);
        let log = sourceview5::View::with_buffer(&buffer);
        log.set_editable(false);
        log.set_monospace(true);
        log.set_wrap_mode(gtk::WrapMode::Char);
        log.set_left_margin(12);
        log.set_top_margin(6);
        log.set_vexpand(true);
        super::name_for_screen_readers(&log, "Raw log");

        let kinds = KINDS.map(|(_, label, icon, class)| {
            let icon = gtk::Image::from_icon_name(icon);
            icon.add_css_class(class);
            let name = gtk::Label::new(Some(label));
            name.add_css_class("numeric");
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            row.append(&icon);
            row.append(&name);
            let button = gtk::ToggleButton::builder()
                .child(&row)
                .active(true)
                .build();
            button.add_css_class("flat");
            button.add_css_class("kind");
            (button, name)
        });
        let note = super::ask::text("");
        note.add_css_class("dim-label");
        note.add_css_class("panel-note");
        Self {
            root: gtk::Box::new(gtk::Orientation::Vertical, 0),
            list_button: gtk::ToggleButton::builder()
                .label("Problems")
                .active(true)
                .build(),
            log_button: gtk::ToggleButton::with_label("Raw log"),
            kinds,
            close: icon_button("window-close-symbolic", "Hide this panel"),
            pages: gtk::Stack::new(),
            note,
            list,
            model,
            log_find: FindBar::new(&log, false),
            log,
            result: RefCell::default(),
            problems: RefCell::default(),
        }
    }

    pub fn set_result(&self, result: Option<Rc<CompileResult>>) {
        let problems = result.as_ref().map(|result| result.problems.clone());
        *self.result.borrow_mut() = result;
        self.set_problems(&problems.unwrap_or_default());
    }

    pub fn set_problems(&self, problems: &[Problem]) {
        *self.problems.borrow_mut() = problems.to_vec();
        self.refresh();
    }

    pub fn show_list(&self) {
        self.list_button.set_active(true);
    }

    fn shows_log(&self) -> bool {
        self.log_button.is_active()
    }

    /// Opens the search bar of the log. Gives false when the log isn't shown.
    pub fn find(&self) -> bool {
        if self.shows_log() {
            self.log_find.open();
        }
        self.shows_log()
    }

    fn refresh(&self) {
        let problems = self.problems.borrow();
        let is_shown = |severity: Severity| {
            let kind = KINDS.iter().position(|(kind, ..)| *kind == severity);
            kind.is_none_or(|kind| self.kinds[kind].0.is_active())
        };
        let mut present = Vec::new();
        for ((severity, name, ..), (button, label)) in KINDS.iter().zip(&self.kinds) {
            let count = problems.iter().filter(|p| p.severity == *severity).count();
            label.set_label(&format!("{name} {count}"));
            let verb = if button.is_active() { "Hide" } else { "Show" };
            let tooltip = format!("{verb} {}", name.to_lowercase());
            button.set_tooltip_text(Some(&tooltip));
            if count > 0 {
                present.push(name.to_lowercase());
            }
        }
        let visible: Vec<_> = problems.iter().filter(|p| is_shown(p.severity)).collect();
        let items: Vec<_> = visible
            .iter()
            .map(|problem| glib::BoxedAnyObject::new((*problem).clone()))
            .collect();
        self.model.splice(0, self.model.n_items(), &items);

        let has_errors = problems.iter().any(|p| p.severity == Severity::Error);
        let result = self.result.borrow();
        let note = match result.as_ref().map(|result| &result.outcome) {
            None => "Compile the project to see its errors and warnings here.".to_owned(),
            Some(Outcome::Failed { .. }) if !has_errors => {
                "The compile failed without naming an error. The raw log may say more.".to_owned()
            }
            Some(Outcome::Stopped) => "The compile was stopped.".to_owned(),
            Some(Outcome::MissingTools { .. }) => "LaTeX is not installed.".to_owned(),
            _ if problems.is_empty() => "No problems found.".to_owned(),
            _ if visible.is_empty() => {
                format!("Nothing to show. Hidden: {}.", present.join(", "))
            }
            _ if problems.len() >= MAX_PROBLEMS => {
                format!("Only the first {MAX_PROBLEMS} problems are listed.")
            }
            _ => String::new(),
        };
        self.note.set_label(&note);
        self.note.set_visible(!note.is_empty());
    }
}

/// How a problem looks in the list.
fn problem_rows() -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_bind(|_, item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let Some(problem) = item.item().and_downcast::<glib::BoxedAnyObject>() else {
            return;
        };
        let problem = problem.borrow::<Problem>();
        let kind = KINDS.iter().find(|(kind, ..)| *kind == problem.severity);
        let (_, _, icon, class) = kind.unwrap_or(&KINDS[0]);
        let icon = gtk::Image::from_icon_name(icon);
        icon.add_css_class(class);
        icon.set_valign(gtk::Align::Start);
        let words = gtk::Box::new(gtk::Orientation::Vertical, 2);
        words.set_hexpand(true);
        let message = gtk::Label::builder()
            .label(&problem.message)
            .wrap(true)
            .wrap_mode(pango::WrapMode::WordChar)
            .xalign(0.0)
            .build();
        words.append(&message);
        if let Some(source) = &problem.source {
            let source = gtk::Label::builder()
                .label(source)
                .xalign(0.0)
                .ellipsize(pango::EllipsizeMode::End)
                .build();
            source.add_css_class("monospace");
            source.add_css_class("dim-label");
            words.append(&source);
        }
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        row.append(&icon);
        row.append(&words);
        if let Some(file) = &problem.file {
            let place = match problem.line {
                Some(line) => format!("{file}:{line}"),
                None => file.clone(),
            };
            let place = gtk::Label::builder()
                .label(&place)
                .valign(gtk::Align::Start)
                .ellipsize(pango::EllipsizeMode::Start)
                .max_width_chars(40)
                .build();
            place.add_css_class("dim-label");
            place.add_css_class("numeric");
            row.append(&place);
        }
        item.set_activatable(problem.file.is_some());
        item.set_child(Some(&row));
    });
    factory.connect_unbind(|_, item| {
        if let Some(item) = item.downcast_ref::<gtk::ListItem>() {
            item.set_child(gtk::Widget::NONE);
        }
    });
    factory
}

impl App {
    pub fn connect_problems(self: &Rc<Self>) {
        let panel = &self.problems;
        panel.log_button.set_group(Some(&panel.list_button));
        let bar = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        bar.add_css_class("panel-bar");
        bar.add_css_class("panel-tabs");
        for button in [&panel.list_button, &panel.log_button] {
            button.add_css_class("panel-tab");
            bar.append(button);
        }
        bar.append(&super::window::spacer());
        for (button, _) in &panel.kinds {
            bar.append(button);
            let app = self.clone();
            button.connect_toggled(move |_| app.problems.refresh());
        }
        bar.append(&panel.close);

        let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
        list.append(&panel.note);
        let scroller = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .child(&panel.list)
            .build();
        list.append(&scroller);
        let log = gtk::Box::new(gtk::Orientation::Vertical, 0);
        log.append(&panel.log_find.root);
        log.append(&gtk::ScrolledWindow::builder().child(&panel.log).build());
        panel.pages.add_named(&list, Some(LIST));
        panel.pages.add_named(&log, Some(LOG));
        panel.root.append(&bar);
        panel.root.append(&panel.pages);
        panel.root.set_size_request(-1, 120);

        panel.log_button.connect_toggled({
            let app = self.clone();
            move |button| {
                let on = button.is_active();
                app.problems
                    .pages
                    .set_visible_child_name(if on { LOG } else { LIST });
                for (kind, _) in &app.problems.kinds {
                    kind.set_visible(!on);
                }
                app.show_log();
            }
        });
        panel.close.connect_clicked({
            let app = self.clone();
            move |_| app.change_settings(|settings| settings.show_problems = false)
        });
        panel.list.connect_activate({
            let app = self.clone();
            move |_, index| {
                let item = app.problems.model.item(index);
                if let Some(problem) = item.and_downcast::<glib::BoxedAnyObject>() {
                    let problem = problem.borrow::<Problem>().clone();
                    app.go_to_problem(&problem);
                }
            }
        });
        adw::StyleManager::default().connect_dark_notify({
            let log = panel.log.downgrade();
            move |_| {
                let buffer = log.upgrade().map(|log| log.buffer());
                if let Some(buffer) = buffer.and_downcast::<sourceview5::Buffer>() {
                    editor::follow_theme(&buffer);
                }
            }
        });
        panel.refresh();
    }

    /// Reads the log again, provided it is on screen.
    pub fn show_log(self: &Rc<Self>) {
        if !self.problems.shows_log() {
            return;
        }
        let source = self.project_id().zip(self.main_file());
        self.spawn(async move |app| {
            let log = match source {
                Some((project, main)) => {
                    match app
                        .background(move |core| core.read_log(project, &main))
                        .await
                    {
                        Ok(log) => log,
                        Err(error) => return app.report(&error),
                    }
                }
                None => None,
            };
            // Before LaTeX itself has started there is no log, only what latexmk printed.
            let last = app.compiling.borrow().last.clone();
            let printed = last.and_then(|last| match &last.outcome {
                Outcome::Failed { output } => Some(output.clone()),
                _ => None,
            });
            let text = log.or(printed).filter(|text| !text.is_empty());
            let text = text.unwrap_or("There is no log yet. Compile the project first.".into());
            let buffer = app.problems.log.buffer();
            buffer.set_text(&text);
            buffer.place_cursor(&buffer.start_iter());
        });
    }
}
