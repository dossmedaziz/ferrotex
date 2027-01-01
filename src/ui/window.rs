//! The main window: its bars and panels, and what the keyboard shortcuts do. From left to right it
//! has the buttons that show and hide panels, the files, the editor and the PDF.

use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk::{gdk, glib, pango};

use super::ask::text;
use super::documents::Conflict;
use super::{App, icon_button, name_for_screen_readers, plural};
use crate::compile::Outcome;
use crate::files::LineEnding;
use crate::paths::{base_name, extension};
use crate::problems::Severity;
use crate::project::Engine;
use crate::settings::Settings;

const ENGINES: [(Engine, &str); 3] = [
    (Engine::Pdflatex, "pdfLaTeX"),
    (Engine::Xelatex, "XeLaTeX"),
    (Engine::Lualatex, "LuaLaTeX"),
];
const RECENT_IN_MENU: usize = 6;
const WELCOME: &str = "welcome";
const PROJECT: &str = "project";

pub struct Window {
    pub root: adw::ApplicationWindow,
    pub notices: gtk::Box,
    pub welcome: super::pages::Welcome,
    pages: gtk::Stack,

    files_toggle: gtk::ToggleButton,
    project_button: gtk::MenuButton,
    project_name: gtk::Label,
    project_menu: gtk::Popover,
    save: gtk::Button,
    status: gtk::Label,
    engine: gtk::DropDown,
    options: gtk::MenuButton,
    main_file: gtk::DropDown,
    compile_on_save: gtk::CheckButton,
    shell_escape: gtk::CheckButton,
    shell_escape_warning: gtk::Label,
    compile: gtk::Button,
    stop: gtk::Button,
    pdf_toggle: gtk::ToggleButton,
    problems_toggle: gtk::ToggleButton,
    settings: gtk::Button,

    /// The files, and everything to the right of them.
    columns: gtk::Paned,
    /// The editor and the PDF.
    work: gtk::Paned,
    /// All of the above, and the problems below them.
    rows: gtk::Paned,
    editor: gtk::Box,
    tab_row: gtk::Box,
    /// Where in the project the file in front is.
    place: gtk::Label,
    editor_pages: gtk::Stack,
    conflict: gtk::Box,
    conflict_text: gtk::Label,
    choose_version: gtk::Button,
    show_in_pdf: gtk::Button,

    problems_button: gtk::ToggleButton,
    errors: gtk::Label,
    warnings: gtk::Label,
    file_state: gtk::Label,
    cursor: gtk::Label,
    line_ending: gtk::Label,
    wrap: gtk::ToggleButton,
    autosave: gtk::ToggleButton,
}

/// A large icon for the bar on the left.
fn large_icon(name: &str) -> gtk::Image {
    gtk::Image::builder().icon_name(name).pixel_size(22).build()
}

fn panel_toggle(icon: &str, name: &str) -> gtk::ToggleButton {
    let button = gtk::ToggleButton::builder()
        .child(&large_icon(icon))
        .build();
    name_for_screen_readers(&button, name);
    button
}

/// A check box whose text may take several lines.
pub fn check(label: &str) -> gtk::CheckButton {
    gtk::CheckButton::with_label(label)
}

pub fn spacer() -> gtk::Box {
    gtk::Box::builder().hexpand(true).build()
}

impl Window {
    pub fn new(application: &adw::Application) -> Self {
        let root = adw::ApplicationWindow::builder()
            .application(application)
            .title(crate::APP_NAME)
            .default_width(1280)
            .default_height(800)
            .build();

        let project_name = gtk::Label::builder()
            .ellipsize(pango::EllipsizeMode::End)
            .max_width_chars(28)
            .build();
        let name_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        name_row.set_halign(gtk::Align::Center);
        name_row.append(&gtk::Image::from_icon_name("folder-symbolic"));
        name_row.append(&project_name);
        name_row.append(&gtk::Image::from_icon_name("pan-down-symbolic"));
        let project_menu = gtk::Popover::new();
        project_menu.add_css_class("menu");
        let project_button = gtk::MenuButton::builder().popover(&project_menu).build();
        project_button.set_child(Some(&name_row));
        project_button.add_css_class("project-button");

        let status = gtk::Label::builder()
            .ellipsize(pango::EllipsizeMode::End)
            .build();
        status.add_css_class("numeric");
        let names: Vec<_> = ENGINES.iter().map(|(_, name)| *name).collect();
        let engine = gtk::DropDown::from_strings(&names);
        engine.set_tooltip_text(Some("LaTeX engine"));
        engine.add_css_class("flat");
        name_for_screen_readers(&engine, "LaTeX engine");
        let compile = labelled("media-playback-start-symbolic", "Compile");
        compile.add_css_class("suggested-action");
        let stop = labelled("media-playback-stop-symbolic", "Stop");
        stop.add_css_class("destructive-action");
        for button in [&compile, &stop] {
            button.add_css_class("compile-button");
        }

        let editor_pages = gtk::Stack::new();
        let settings = gtk::Button::builder()
            .child(&large_icon("texdesk-settings-symbolic"))
            .tooltip_text("Settings (Ctrl+,)")
            .build();
        name_for_screen_readers(&settings, "Settings");

        let nothing = gtk::Label::new(Some("Select a file to edit it."));
        nothing.add_css_class("dim-label");
        editor_pages.add_named(&nothing, Some("empty"));

        let window = Self {
            root,
            notices: gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .spacing(8)
                .halign(gtk::Align::End)
                .valign(gtk::Align::End)
                .margin_end(16)
                .margin_bottom(44)
                .build(),
            welcome: super::pages::Welcome::new(),
            pages: gtk::Stack::new(),
            files_toggle: panel_toggle("texdesk-files-symbolic", "Show files"),
            project_button,
            project_name,
            project_menu,
            save: icon_button("document-save-symbolic", "Save (Ctrl+S)"),
            status,
            engine,
            options: gtk::MenuButton::builder()
                .icon_name("preferences-other-symbolic")
                .tooltip_text("Compile options")
                .build(),
            main_file: gtk::DropDown::from_strings(&[]),
            compile_on_save: check("Compile after every save"),
            shell_escape: check("Allow this project to run programs (shell escape)"),
            shell_escape_warning: text("This project can run any program when it compiles."),
            compile,
            stop,
            pdf_toggle: panel_toggle("texdesk-pdf-symbolic", "Show PDF"),
            problems_toggle: panel_toggle("texdesk-problems-symbolic", "Show problems and log"),
            settings,
            columns: gtk::Paned::new(gtk::Orientation::Horizontal),
            work: gtk::Paned::new(gtk::Orientation::Horizontal),
            rows: gtk::Paned::new(gtk::Orientation::Vertical),
            editor: gtk::Box::new(gtk::Orientation::Vertical, 0),
            tab_row: gtk::Box::new(gtk::Orientation::Horizontal, 0),
            place: gtk::Label::builder()
                .xalign(0.0)
                .ellipsize(pango::EllipsizeMode::Start)
                .build(),
            editor_pages,
            conflict: gtk::Box::new(gtk::Orientation::Horizontal, 8),
            conflict_text: text(""),
            choose_version: gtk::Button::with_label("Choose a version"),
            show_in_pdf: icon_button(
                "go-next-symbolic",
                "Show this line in the PDF (Ctrl+J). Double-click the PDF to come back.",
            ),
            problems_button: gtk::ToggleButton::new(),
            errors: gtk::Label::new(None),
            warnings: gtk::Label::new(None),
            file_state: gtk::Label::new(None),
            cursor: gtk::Label::new(None),
            line_ending: gtk::Label::new(None),
            wrap: gtk::ToggleButton::new(),
            autosave: gtk::ToggleButton::new(),
        };
        window.options.add_css_class("flat");
        name_for_screen_readers(&window.options, "Compile options");
        window
    }

    fn header(&self) -> adw::HeaderBar {
        let header = adw::HeaderBar::builder()
            .title_widget(&self.project_button)
            .build();
        header.pack_start(&self.save);
        // From right to left.
        header.pack_end(&self.stop);
        header.pack_end(&self.compile);
        header.pack_end(&self.options);
        header.pack_end(&self.engine);
        header.pack_end(&self.status);
        header
    }

    /// The bar on the left, which shows and hides the panels.
    fn activity_bar(&self) -> gtk::Box {
        let bar = gtk::Box::new(gtk::Orientation::Vertical, 0);
        bar.add_css_class("activity-bar");
        for toggle in [&self.files_toggle, &self.pdf_toggle, &self.problems_toggle] {
            bar.append(toggle);
        }
        bar.append(&gtk::Box::builder().vexpand(true).build());
        bar.append(&self.settings);
        bar
    }

    fn options_popover(&self) -> gtk::Popover {
        let column = gtk::Box::new(gtk::Orientation::Vertical, 10);
        column.add_css_class("options");
        column.append(&text(
            "When the open file is only part of a document, compile:",
        ));
        column.append(&self.main_file);
        column.append(&self.compile_on_save);
        column.append(&self.shell_escape);
        self.shell_escape_warning.add_css_class("warning");
        column.append(&self.shell_escape_warning);
        name_for_screen_readers(&self.main_file, "Document to compile");
        gtk::Popover::builder().child(&column).build()
    }

    fn status_bar(&self) -> gtk::Box {
        let bar = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        bar.add_css_class("status-bar");
        let counts = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        for (icon, count) in [
            ("dialog-error-symbolic", &self.errors),
            ("dialog-warning-symbolic", &self.warnings),
        ] {
            count.add_css_class("numeric");
            counts.append(&gtk::Image::from_icon_name(icon));
            counts.append(count);
        }
        self.problems_button.set_child(Some(&counts));
        self.cursor.add_css_class("numeric");
        bar.append(&self.problems_button);
        bar.append(&self.file_state);
        bar.append(&spacer());
        bar.append(&self.cursor);
        bar.append(&self.line_ending);
        bar.append(&self.wrap);
        bar.append(&self.autosave);
        bar
    }
}

fn labelled(icon: &str, label: &str) -> gtk::Button {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    row.append(&gtk::Image::from_icon_name(icon));
    row.append(&gtk::Label::new(Some(label)));
    gtk::Button::builder().child(&row).build()
}

/// One line of a menu, with the shortcut that does the same.
fn menu_item(label: &str, shortcut: &str) -> gtk::Button {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 24);
    let name = gtk::Label::builder()
        .label(label)
        .xalign(0.0)
        .hexpand(true)
        .ellipsize(pango::EllipsizeMode::End)
        .max_width_chars(36)
        .build();
    row.append(&name);
    if !shortcut.is_empty() {
        let shortcut = gtk::Label::new(Some(shortcut));
        shortcut.add_css_class("dim-label");
        row.append(&shortcut);
    }
    let button = gtk::Button::builder().child(&row).build();
    button.add_css_class("flat");
    button
}

/// Fills a popover with lines to choose from. It closes before the chosen action runs.
pub struct Menu {
    popover: gtk::Popover,
    column: gtk::Box,
}

impl Menu {
    pub fn new(popover: &gtk::Popover) -> Self {
        let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
        popover.set_child(Some(&column));
        Self {
            popover: popover.clone(),
            column,
        }
    }

    pub fn item(&self, label: &str, shortcut: &str, action: impl Fn() + 'static) -> gtk::Button {
        let button = menu_item(label, shortcut);
        let popover = self.popover.downgrade();
        button.connect_clicked(move |_| {
            if let Some(popover) = popover.upgrade() {
                popover.popdown();
            }
            action();
        });
        self.column.append(&button);
        button
    }

    pub fn note(&self, label: &str) {
        let label = text(label);
        label.add_css_class("menu-note");
        self.column.append(&label);
    }

    pub fn separator(&self) {
        let line = gtk::Separator::new(gtk::Orientation::Horizontal);
        self.column.append(&line);
    }
}

impl App {
    pub fn connect_window(self: &Rc<Self>) {
        self.assemble();
        self.connect_header();
        self.connect_status_bar();
        self.connect_welcome();
        let window = &self.window;

        // Before the widgets' own keys, so that these always work.
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        keys.connect_key_pressed({
            let app = self.clone();
            move |_, key, _, modifiers| {
                if app.on_shortcut(key, modifiers) {
                    glib::Propagation::Stop
                } else {
                    glib::Propagation::Proceed
                }
            }
        });
        window.root.add_controller(keys);

        window.root.connect_is_active_notify({
            let app = self.clone();
            move |root| {
                // Changes may have been missed while another window was in use.
                if root.is_active() {
                    app.recheck_all();
                }
            }
        });
        window.root.connect_close_request({
            let app = self.clone();
            move |_| {
                app.leave();
                glib::Propagation::Stop
            }
        });
    }

    fn assemble(&self) {
        let window = &self.window;
        window.options.set_popover(Some(&window.options_popover()));

        let bar = adw::TabBar::builder()
            .view(&self.documents.tabs)
            .autohide(false)
            .expand_tabs(false)
            .hexpand(true)
            .build();
        window.tab_row.append(&bar);
        window.show_in_pdf.add_css_class("tab-action");
        window.tab_row.append(&window.show_in_pdf);
        window.tab_row.add_css_class("tab-row");
        window.place.add_css_class("tool-bar");
        window.conflict.add_css_class("banner");
        window
            .conflict
            .append(&gtk::Image::from_icon_name("dialog-warning-symbolic"));
        window.conflict_text.set_hexpand(true);
        window.conflict.append(&window.conflict_text);
        window.conflict.append(&window.choose_version);
        window
            .editor_pages
            .add_named(&self.documents.tabs, Some("tabs"));
        window.editor_pages.set_vexpand(true);
        window.editor.append(&window.tab_row);
        window.editor.append(&window.place);
        window.editor.append(&window.conflict);
        window.editor.append(&window.editor_pages);
        window.editor.set_size_request(300, -1);

        let panes = [
            (&window.work, &window.editor, &self.pdf.root, 560),
            (
                &window.rows,
                &gtk::Box::new(gtk::Orientation::Vertical, 0),
                &self.problems.root,
                500,
            ),
        ];
        let [(work, editor, pdf, at), (rows, _, problems, below)] = panes;
        work.set_start_child(Some(editor));
        work.set_end_child(Some(pdf));
        work.set_position(at);
        for panel in [
            &self.tree.root,
            &window.editor,
            &self.pdf.root,
            &self.problems.root,
        ] {
            super::make_panel(panel);
        }
        window.columns.set_start_child(Some(&self.tree.root));
        window.columns.set_end_child(Some(work));
        window.columns.set_position(220);
        window.columns.set_resize_start_child(false);
        rows.set_start_child(Some(&window.columns));
        rows.set_end_child(Some(problems));
        rows.set_position(below);
        rows.set_resize_end_child(false);
        rows.set_vexpand(true);
        for paned in [work, rows, &window.columns] {
            paned.set_shrink_start_child(false);
            paned.set_shrink_end_child(false);
        }

        let project = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let middle = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        rows.set_hexpand(true);
        rows.add_css_class("project-panels");
        middle.append(&window.activity_bar());
        middle.append(rows);
        project.add_css_class("project");
        project.append(&window.header());
        project.append(&middle);
        project.append(&window.status_bar());
        window.pages.add_named(&window.welcome.root, Some(WELCOME));
        window.pages.add_named(&project, Some(PROJECT));
        // Otherwise the welcome screen couldn't get smaller than the project's.
        window.pages.set_hhomogeneous(false);
        window.pages.set_vhomogeneous(false);

        let overlay = gtk::Overlay::new();
        overlay.set_child(Some(&window.pages));
        overlay.add_overlay(&window.notices);
        window.root.set_content(Some(&overlay));
    }

    fn connect_header(self: &Rc<Self>) {
        let window = &self.window;
        let on_toggle = |button: &gtk::ToggleButton, change: fn(&mut Settings, bool)| {
            let app = self.clone();
            button.connect_toggled(move |button| {
                let on = button.is_active();
                app.unless_updating(|app| app.change_settings(|settings| change(settings, on)));
            });
        };
        on_toggle(&window.files_toggle, |s, on| s.show_file_tree = on);
        on_toggle(&window.pdf_toggle, |s, on| s.show_pdf = on);
        on_toggle(&window.problems_toggle, |s, on| s.show_problems = on);
        on_toggle(&window.problems_button, |s, on| s.show_problems = on);

        window.project_menu.connect_show({
            let app = self.clone();
            move |_| app.spawn(|app| async move { app.fill_project_menu().await })
        });
        let on_click = |button: &gtk::Button, action: fn(&Rc<Self>)| {
            let app = self.clone();
            button.connect_clicked(move |_| action(&app));
        };
        on_click(&window.save, Self::save_active);
        on_click(&window.settings, Self::show_settings_window);
        on_click(&window.compile, |app| app.compile_soon(true));
        on_click(&window.stop, |app| app.stop_compiling());
        on_click(&window.show_in_pdf, Self::show_in_pdf);
        on_click(&window.choose_version, |app| {
            if let Some(doc) = app.documents.active_text() {
                app.spawn(async move |app| {
                    app.resolve_conflict(&doc).await;
                });
            }
        });

        window.engine.connect_selected_notify({
            let app = self.clone();
            move |choice| {
                let engine = usize::try_from(choice.selected()).ok();
                let Some((engine, _)) = engine.and_then(|index| ENGINES.get(index)) else {
                    return;
                };
                app.unless_updating(|app| app.change_config(|config| config.engine = *engine));
            }
        });
        if let Some(popover) = window.options.popover() {
            let app = self.clone();
            // Files may have been added or edited.
            popover.connect_show(move |_| {
                app.spawn(|app| async move {
                    app.refresh_setup().await;
                });
            });
        }
        window.main_file.connect_selected_item_notify({
            let app = self.clone();
            move |choice| {
                let chosen = choice.selected_item().and_downcast::<gtk::StringObject>();
                let Some(file) = chosen.map(|file| file.string().to_string()) else {
                    return;
                };
                app.unless_updating(|app| {
                    // The list may start with a line that asks to choose.
                    if app.main_file_choices().contains(&file) {
                        app.change_config(move |config| config.main_file = Some(file.clone()));
                    }
                });
            }
        });
        window.compile_on_save.connect_toggled({
            let app = self.clone();
            move |button| {
                let on = button.is_active();
                app.unless_updating(|app| app.change_settings(|s| s.compile_on_save = on));
            }
        });
        window.shell_escape.connect_toggled({
            let app = self.clone();
            move |button| {
                let on = button.is_active();
                app.unless_updating(|app| {
                    // An open menu takes the first click that is meant for the question.
                    app.window.options.popdown();
                    app.spawn(async move |app| app.set_shell_escape(on).await);
                });
            }
        });
    }

    fn connect_status_bar(self: &Rc<Self>) {
        let on_toggle = |button: &gtk::ToggleButton, change: fn(&mut Settings, bool)| {
            let app = self.clone();
            button.connect_toggled(move |button| {
                let on = button.is_active();
                app.unless_updating(|app| app.change_settings(|settings| change(settings, on)));
            });
        };
        on_toggle(&self.window.wrap, |s, on| s.line_wrap = on);
        on_toggle(&self.window.autosave, |s, on| s.autosave = on);
    }

    /// Runs a reaction to a control, unless the app itself changed that control.
    fn unless_updating(self: &Rc<Self>, react: impl FnOnce(&Rc<Self>)) {
        if !self.flags.updating.get() {
            react(self);
        }
    }

    /// Changes controls without that counting as the user changing them.
    fn update(&self, change: impl FnOnce(&Window)) {
        let before = self.flags.updating.replace(true);
        change(&self.window);
        self.flags.updating.set(before);
    }

    async fn fill_project_menu(self: &Rc<Self>) {
        let Some(project) = self.project() else {
            return;
        };
        let fill = |recent: &[crate::recent::RecentProject]| {
            let menu = Menu::new(&self.window.project_menu);
            let item = |label: &str, shortcut: &str, action: fn(&Rc<Self>)| {
                let app = self.clone();
                menu.item(label, shortcut, move || action(&app))
            };
            menu.note(&project.path);
            item("New project…", "Ctrl N", Self::show_new_project);
            item("Open folder…", "Ctrl O", Self::open_folder);
            if !recent.is_empty() {
                menu.note("Recent projects");
            }
            for project in recent {
                let (app, path) = (self.clone(), project.path.clone());
                let open = move || app.open_recent(path.clone());
                let button = menu.item(&project.name, "", open);
                button.set_tooltip_text(Some(&project.path));
            }
            menu.separator();
            item("Close project", "", Self::close_project);
        };
        fill(&[]);
        let recent = self.background(|core| Ok(core.recent_projects())).await;
        let mut recent = recent.unwrap_or_default();
        recent.retain(|other| other.available && other.path != project.path);
        recent.truncate(RECENT_IN_MENU);
        if !recent.is_empty() {
            fill(&recent);
        }
    }

    fn on_shortcut(self: &Rc<Self>, key: gdk::Key, modifiers: gdk::ModifierType) -> bool {
        let other = gdk::ModifierType::ALT_MASK | gdk::ModifierType::SUPER_MASK;
        if !modifiers.contains(gdk::ModifierType::CONTROL_MASK) || modifiers.intersects(other) {
            return false;
        }
        let focus = gtk::prelude::GtkWindowExt::focus(&self.window.root);
        let shift = modifiers.contains(gdk::ModifierType::SHIFT_MASK);
        // The tabs would use these to go to the first and last file.
        if let Some(view) = focus
            .as_ref()
            .and_then(|f| f.downcast_ref::<gtk::TextView>())
        {
            let step = match key {
                gdk::Key::Home | gdk::Key::KP_Home => -1,
                gdk::Key::End | gdk::Key::KP_End => 1,
                _ => 0,
            };
            if step != 0 {
                view.emit_move_cursor(gtk::MovementStep::BufferEnds, step, shift);
                return true;
            }
        }
        let in_project = self.project_id().is_some();
        let inside = |panel: &gtk::Widget| focus.as_ref().is_some_and(|f| f.is_ancestor(panel));
        if in_project && inside(self.pdf.root.upcast_ref()) && self.pdf_shortcut(key) {
            return true;
        }
        if shift {
            return false;
        }
        match key.to_lower() {
            gdk::Key::n => self.show_new_project(),
            gdk::Key::o => self.open_folder(),
            gdk::Key::comma => self.show_settings_window(),
            _ if !in_project => return false,
            gdk::Key::s => self.save_active(),
            gdk::Key::Return | gdk::Key::KP_Enter => self.compile_soon(true),
            gdk::Key::j => self.show_in_pdf(),
            gdk::Key::w => {
                if let Some(tab) = self.documents.active() {
                    self.spawn(async move |app| app.close_tab(&tab).await);
                }
            }
            gdk::Key::Page_Down | gdk::Key::KP_Page_Down => self.cycle_tab(1),
            gdk::Key::Page_Up | gdk::Key::KP_Page_Up => self.cycle_tab(-1),
            gdk::Key::f if inside(self.problems.root.upcast_ref()) && self.problems.find() => {}
            gdk::Key::f => match self.documents.active_text() {
                Some(doc) => doc.find.open(),
                None => return false,
            },
            _ => return false,
        }
        true
    }

    fn cycle_tab(&self, step: i32) {
        let tabs = &self.documents.tabs;
        let count = tabs.n_pages();
        if let Some(page) = tabs.selected_page()
            && count > 1
        {
            let next = (tabs.page_position(&page) + step).rem_euclid(count);
            tabs.set_selected_page(&tabs.nth_page(next));
            if let Some(doc) = self.documents.active_text() {
                doc.view.grab_focus();
            }
        }
    }

    /// Asks about unsaved edits and then closes the app.
    fn leave(self: &Rc<Self>) {
        if self.flags.leaving.replace(true) {
            return;
        }
        self.spawn(async move |app| {
            if app.confirm_leaving().await {
                app.core.stop_compile();
                app.window.root.destroy();
            }
            app.flags.leaving.set(false);
        });
    }

    // ------------------------------------------------------------ showing what is going on

    pub fn show_project(self: &Rc<Self>) {
        let window = &self.window;
        let project = self.project();
        let title = project.as_ref().map_or_else(
            || crate::APP_NAME.to_owned(),
            |project| format!("{} – {}", project.name, crate::APP_NAME),
        );
        window.root.set_title(Some(&title));
        window
            .project_name
            .set_label(project.as_ref().map_or("", |p| p.name.as_str()));
        window
            .pages
            .set_visible_child_name(if project.is_some() { PROJECT } else { WELCOME });
        if project.is_none() {
            self.spawn(|app| async move { app.refresh_recent().await });
        }
        self.show_setup();
        self.show_compiling();
        self.show_active_tab();
    }

    pub fn show_panels(&self, settings: &Settings) {
        self.tree.root.set_visible(settings.show_file_tree);
        self.pdf.root.set_visible(settings.show_pdf);
        self.problems.root.set_visible(settings.show_problems);
        self.pdf.show_problems_button(!settings.show_problems);
        let hint = |shown, panel| Some(format!("{} {panel}", if shown { "Hide" } else { "Show" }));
        self.update(|window| {
            window.files_toggle.set_active(settings.show_file_tree);
            window.pdf_toggle.set_active(settings.show_pdf);
            window.problems_toggle.set_active(settings.show_problems);
            window.problems_button.set_active(settings.show_problems);
            for (button, name, on) in [
                (&window.wrap, "Wrap", settings.line_wrap),
                (&window.autosave, "Autosave", settings.autosave),
            ] {
                button.set_active(on);
                button.set_label(&format!("{name}: {}", if on { "On" } else { "Off" }));
            }
            window.compile_on_save.set_active(settings.compile_on_save);
        });
        let window = &self.window;
        let files = hint(settings.show_file_tree, "files");
        window.files_toggle.set_tooltip_text(files.as_deref());
        let pdf = hint(settings.show_pdf, "PDF");
        window.pdf_toggle.set_tooltip_text(pdf.as_deref());
        let problems = hint(settings.show_problems, "problems and log");
        window.problems_toggle.set_tooltip_text(problems.as_deref());
    }

    /// The files the user can choose as the main one.
    fn main_file_choices(&self) -> Vec<String> {
        let setup = self.setup.borrow();
        let Some(setup) = setup.as_ref() else {
            return Vec::new();
        };
        let mut files = setup.candidates.clone();
        if let Some(main) = setup.main_file()
            && !files.iter().any(|file| file == main)
        {
            files.push(main.to_owned());
        }
        files
    }

    pub fn show_setup(&self) {
        let setup = self.setup.borrow().clone();
        let files = self.main_file_choices();
        self.update(|window| {
            window.engine.set_sensitive(setup.is_some());
            window.options.set_sensitive(setup.is_some());
            let Some(setup) = &setup else {
                return;
            };
            let engine = ENGINES.iter().position(|(e, _)| *e == setup.config.engine);
            window
                .engine
                .set_selected(u32::try_from(engine.unwrap_or(0)).unwrap_or(0));
            window.shell_escape.set_active(setup.config.shell_escape);
            window
                .shell_escape_warning
                .set_visible(setup.config.shell_escape);

            let mut names: Vec<&str> = files.iter().map(String::as_str).collect();
            let main = setup.main_file();
            if main.is_none() {
                let nothing = "No file with \\documentclass";
                names.insert(
                    0,
                    if files.is_empty() {
                        nothing
                    } else {
                        "Choose a file"
                    },
                );
            }
            let selected = names
                .iter()
                .position(|name| Some(*name) == main)
                .unwrap_or(0);
            window
                .main_file
                .set_model(Some(&gtk::StringList::new(&names)));
            window
                .main_file
                .set_selected(u32::try_from(selected).unwrap_or(0));
            window.main_file.set_sensitive(!files.is_empty());
        });
        self.show_what_compiles();
    }

    /// Says on the button what it would compile now.
    fn show_what_compiles(&self) {
        let open = self.documents.active().map(|tab| tab.path());
        let setup = self.setup.borrow();
        let file = setup
            .as_ref()
            .and_then(|setup| setup.file_to_compile(open.as_deref()));
        let tooltip = match file {
            Some(file) => format!("Save everything and compile {file} (Ctrl+Enter)"),
            None => "Save everything and compile (Ctrl+Enter)".to_owned(),
        };
        self.window.compile.set_tooltip_text(Some(&tooltip));
    }

    pub fn show_compiling(self: &Rc<Self>) {
        let window = &self.window;
        let compiling = self.compiling.borrow();
        window.compile.set_visible(compiling.since.is_none());
        window.stop.set_visible(compiling.since.is_some());
        let last = compiling.last.as_ref();
        let (text, class) = match (compiling.since, last.map(|last| &last.outcome)) {
            (Some(since), _) => {
                let seconds = since.elapsed().as_secs();
                // This comes back every second for as long as the compile takes.
                let app = Rc::downgrade(self);
                let again = Duration::from_millis(1000)
                    - Duration::from_millis(u64::from(since.elapsed().subsec_millis()));
                glib::timeout_add_local_once(again, move || {
                    if let Some(app) = app.upgrade()
                        && app.compiling.borrow().since == Some(since)
                    {
                        app.show_compiling();
                    }
                });
                match seconds {
                    0 => ("Compiling…".to_owned(), ""),
                    _ => (format!("Compiling… {seconds} s"), ""),
                }
            }
            (None, None) => (String::new(), ""),
            (None, Some(Outcome::Succeeded)) => {
                let seconds = last.map_or(0.0, |last| last.seconds);
                (format!("Compiled in {seconds:.1} s"), "success")
            }
            (None, Some(Outcome::Failed { .. })) => ("Compile failed".to_owned(), "error"),
            (None, Some(Outcome::Stopped)) => ("Stopped".to_owned(), ""),
            (None, Some(Outcome::MissingTools { .. })) => {
                ("LaTeX is not installed".to_owned(), "error")
            }
        };
        window.status.set_label(&text);
        window.status.set_css_classes(&["numeric", "status", class]);

        let count = |severity| {
            let problems = last.map_or(&[][..], |last| &last.problems);
            problems.iter().filter(|p| p.severity == severity).count()
        };
        let (errors, warnings) = (count(Severity::Error), count(Severity::Warning));
        for (label, count, class) in [
            (&window.errors, errors, "error"),
            (&window.warnings, warnings, "warning"),
        ] {
            label.set_label(&count.to_string());
            // Together with its icon.
            for widget in [Some(label.clone().upcast()), label.prev_sibling()]
                .into_iter()
                .flatten()
            {
                if count > 0 {
                    widget.add_css_class(class);
                } else {
                    widget.remove_css_class(class);
                }
            }
        }
        let label = format!(
            "{}, {}",
            plural(errors, "error"),
            plural(warnings, "warning")
        );
        window.problems_button.set_tooltip_text(Some(&label));
        name_for_screen_readers(&window.problems_button, &label);
    }

    /// Shows what belongs to the file in front.
    pub fn show_active_tab(self: &Rc<Self>) {
        let window = &self.window;
        let tab = self.documents.active();
        let path = tab.as_ref().map(|tab| tab.path());
        window.tab_row.set_visible(tab.is_some());
        window.place.set_visible(tab.is_some());
        let place = path.as_deref().unwrap_or_default().replace('/', "  ›  ");
        window.place.set_label(&place);
        self.show_what_compiles();
        let page = if tab.is_some() { "tabs" } else { "empty" };
        window.editor_pages.set_visible_child_name(page);
        let is_tex = path.as_deref().is_some_and(|path| extension(path) == "tex");
        window.show_in_pdf.set_visible(is_tex);
        self.tree.select(path.as_deref());
        self.show_file_state();
        self.show_cursor();
    }

    pub fn show_file_state(&self) {
        let window = &self.window;
        let doc = self.documents.active_text();
        window
            .save
            .set_sensitive(doc.as_ref().is_some_and(|doc| doc.0.is_dirty()));
        let conflict = doc.as_ref().and_then(|doc| doc.conflict.get());
        let state = match (&doc, conflict) {
            (None, _) => "",
            (_, Some(Conflict::Changed)) => "Not saved: changed on disk",
            (_, Some(Conflict::Deleted)) => "Not saved: deleted on disk",
            (Some(doc), _) if doc.saving.get() => "Saving…",
            (Some(doc), _) if doc.0.is_dirty() => "Unsaved changes",
            _ => "Saved",
        };
        window.file_state.set_label(state);
        window.conflict.set_visible(conflict.is_some());
        if let (Some(doc), Some(conflict)) = (doc, conflict) {
            let path = doc.0.path();
            let what = match conflict {
                Conflict::Changed => "was changed",
                Conflict::Deleted => "was deleted",
            };
            window.conflict_text.set_label(&format!(
                "{} {what} by another program. Your edits are not saved.",
                base_name(&path)
            ));
        }
    }

    pub fn show_cursor(&self) {
        let window = &self.window;
        let doc = self.documents.active_text();
        window.cursor.set_visible(doc.is_some());
        window.line_ending.set_visible(false);
        if let Some(doc) = doc {
            let cursor = doc.buffer.iter_at_mark(&doc.buffer.get_insert());
            let (line, column) = (cursor.line() + 1, cursor.line_offset() + 1);
            window.cursor.set_label(&format!("Ln {line}, Col {column}"));
            let ending = match doc.line_ending.get() {
                LineEnding::Lf => "",
                LineEnding::Crlf => "CRLF",
                LineEnding::Cr => "CR",
            };
            window.line_ending.set_label(ending);
            window.line_ending.set_visible(!ending.is_empty());
        }
    }
}
