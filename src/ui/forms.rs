//! The windows for making a project and for the settings.

use std::cell::Cell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::pango;

use super::App;
use super::ask::{heading, modal, text};
use super::window::spacer;
use crate::settings::{Settings, ThemeChoice};
use crate::templates::Template;

const TEMPLATES: [(Template, &str, &str); 4] = [
    (Template::Blank, "Blank", "An empty document"),
    (Template::Article, "Article", "Title, abstract and sections"),
    (
        Template::Report,
        "Report",
        "Title page, contents and chapters",
    ),
    (Template::Beamer, "Beamer", "Slides for a presentation"),
];
const THEMES: [(ThemeChoice, &str); 3] = [
    (ThemeChoice::System, "Same as the system"),
    (ThemeChoice::Light, "Light"),
    (ThemeChoice::Dark, "Dark"),
];
const FONT_SIZES: [u8; 12] = [11, 12, 13, 14, 15, 16, 17, 18, 20, 22, 24, 28];

fn field(label: &str, control: &impl IsA<gtk::Widget>) -> gtk::Box {
    let column = gtk::Box::new(gtk::Orientation::Vertical, 4);
    column.append(&text(label));
    column.append(control);
    super::name_for_screen_readers(control.as_ref(), label);
    column
}

/// A check box with an explanation below its label. Clicking the words works too.
fn explained(button: &gtk::CheckButton, label: &str, hint: &str) -> gtk::Box {
    let hint = text(hint);
    hint.add_css_class("dim-label");
    hint.add_css_class("caption");
    let words = gtk::Box::new(gtk::Orientation::Vertical, 2);
    words.append(&text(label));
    words.append(&hint);
    let click = gtk::GestureClick::new();
    click.connect_released({
        let button = button.downgrade();
        move |_, _, _, _| {
            if let Some(button) = button.upgrade() {
                button.grab_focus();
                button.activate();
            }
        }
    });
    words.add_controller(click);
    button.set_valign(gtk::Align::Start);
    super::name_for_screen_readers(button, label);
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    row.append(button);
    row.append(&words);
    row
}

/// What the new-project window consists of.
struct NewProject {
    window: adw::Window,
    name: gtk::Entry,
    location: gtk::Label,
    has_location: Cell<bool>,
    templates: Vec<gtk::CheckButton>,
    error: gtk::Label,
    create: gtk::Button,
    busy: Cell<bool>,
}

impl NewProject {
    fn refresh(&self) {
        let ready = !self.name.text().trim().is_empty() && self.has_location.get();
        self.create.set_sensitive(ready && !self.busy.get());
    }

    fn show_location(&self, app: &App) {
        let location = app.core.new_project_location();
        self.has_location.set(location.is_some());
        let shown = location.map(|folder| folder.display().to_string());
        self.location
            .set_label(shown.as_deref().unwrap_or("No folder chosen"));
        self.location.set_tooltip_text(shown.as_deref());
        self.refresh();
    }

    fn show_error(&self, error: Option<&str>) {
        self.error.set_label(error.unwrap_or_default());
        self.error.set_visible(error.is_some());
    }

    fn template(&self) -> Template {
        let chosen = self.templates.iter().position(CheckButtonExt::is_active);
        TEMPLATES[chosen.unwrap_or(0).min(TEMPLATES.len() - 1)].0
    }
}

impl App {
    /// Whether another window waits for the user, so that a second one shouldn't open.
    fn has_modal(&self) -> bool {
        let windows = gtk::Window::list_toplevels();
        let windows = windows
            .iter()
            .filter_map(|w| w.downcast_ref::<gtk::Window>());
        windows.into_iter().any(|w| w.is_modal() && w.is_visible())
    }

    pub fn show_new_project(self: &Rc<Self>) {
        if self.has_modal() {
            return;
        }
        let window = modal(&self.window.root, "New project");
        let form = Rc::new(NewProject {
            window,
            name: gtk::Entry::builder()
                .max_length(255)
                .activates_default(true)
                .build(),
            location: gtk::Label::builder()
                .xalign(0.0)
                .hexpand(true)
                .ellipsize(pango::EllipsizeMode::Start)
                .build(),
            has_location: Cell::new(false),
            templates: TEMPLATES.iter().map(|_| gtk::CheckButton::new()).collect(),
            error: text(""),
            create: gtk::Button::with_label("Create project"),
            busy: Cell::new(false),
        });
        let change = gtk::Button::with_label("Change…");
        let place = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        place.append(&form.location);
        place.append(&change);

        let templates = gtk::Box::new(gtk::Orientation::Vertical, 8);
        for (button, (_, label, hint)) in form.templates.iter().zip(TEMPLATES) {
            button.set_group(form.templates.first().filter(|first| *first != button));
            templates.append(&explained(button, label, hint));
        }
        if let Some(article) = form.templates.get(1) {
            article.set_active(true);
        }
        form.error.add_css_class("error");
        form.create.add_css_class("suggested-action");
        let cancel = gtk::Button::with_label("Cancel");
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        buttons.append(&spacer());
        buttons.append(&cancel);
        buttons.append(&form.create);

        let content = gtk::Box::new(gtk::Orientation::Vertical, 16);
        content.add_css_class("dialog-content");
        content.append(&heading("New project"));
        content.append(&field("Name", &form.name));
        content.append(&field("Location", &place));
        content.append(&field("Template", &templates));
        content.append(&form.error);
        content.append(&buttons);
        form.window.set_content(Some(&content));
        form.window.set_default_widget(Some(&form.create));
        form.show_error(None);
        form.show_location(self);

        form.name.connect_changed({
            let form = Rc::downgrade(&form);
            move |_| {
                if let Some(form) = form.upgrade() {
                    form.show_error(None);
                    form.refresh();
                }
            }
        });
        change.connect_clicked({
            let (app, form) = (self.clone(), Rc::downgrade(&form));
            move |_| {
                let Some(form) = form.upgrade() else {
                    return;
                };
                app.spawn(async move |app| {
                    let start = app.core.new_project_location();
                    let title = "Where should new projects go?";
                    if let Some(folder) = app.choose_folder(&form.window, title, start).await {
                        let saved = app
                            .background(move |core| core.set_new_project_location(&folder))
                            .await;
                        form.show_error(saved.err().map(|e| e.to_string()).as_deref());
                        form.show_location(&app);
                    }
                });
            }
        });
        cancel.connect_clicked({
            let window = form.window.clone();
            move |_| window.close()
        });
        form.create.connect_clicked({
            let (app, form) = (self.clone(), Rc::downgrade(&form));
            move |_| {
                if let Some(form) = form.upgrade() {
                    app.create_from(form);
                }
            }
        });
        form.window.present();
        form.name.grab_focus();
        // The window keeps the form, and drops it when it is destroyed.
        let window = form.window.clone();
        let form = Cell::new(Some(form));
        window.connect_destroy(move |_| drop(form.take()));
    }

    fn create_from(self: &Rc<Self>, form: Rc<NewProject>) {
        if form.busy.replace(true) {
            return;
        }
        form.refresh();
        form.show_error(None);
        self.spawn(async move |app| {
            let name = form.name.text().to_string();
            match app.create_project(name, form.template()).await {
                Ok(true) => form.window.destroy(),
                Ok(false) => {}
                Err(error) => form.show_error(Some(&error.to_string())),
            }
            form.busy.set(false);
            form.refresh();
        });
    }

    /// Everything here takes effect, and is saved, as soon as it is changed.
    pub fn show_settings_window(self: &Rc<Self>) {
        if self.has_modal() {
            return;
        }
        let settings = self.settings.borrow().clone();
        let window = modal(&self.window.root, "Settings");
        let content = gtk::Box::new(gtk::Orientation::Vertical, 14);
        content.add_css_class("dialog-content");
        content.append(&heading("Settings"));

        let row = |label: &str, choice: &gtk::DropDown| {
            let line = gtk::Box::new(gtk::Orientation::Horizontal, 12);
            let name = text(label);
            name.set_hexpand(true);
            line.append(&name);
            line.append(choice);
            super::name_for_screen_readers(choice, label);
            content.append(&line);
        };
        let select = |choice: &gtk::DropDown, index: Option<usize>| {
            choice.set_selected(u32::try_from(index.unwrap_or(0)).unwrap_or(0));
        };
        let theme = gtk::DropDown::from_strings(&THEMES.map(|(_, label)| label));
        select(
            &theme,
            THEMES.iter().position(|(t, _)| *t == settings.theme),
        );
        theme.connect_selected_notify({
            let app = self.clone();
            move |choice| {
                let index = usize::try_from(choice.selected()).unwrap_or(0);
                if let Some((theme, _)) = THEMES.get(index) {
                    app.change_settings(|settings| settings.theme = *theme);
                }
            }
        });
        row("Theme", &theme);

        // Somebody may have put another size in the settings file.
        let mut sizes = FONT_SIZES.to_vec();
        sizes.push(settings.font_size);
        sizes.sort_unstable();
        sizes.dedup();
        let labels: Vec<_> = sizes.iter().map(u8::to_string).collect();
        let labels: Vec<_> = labels.iter().map(String::as_str).collect();
        let size = gtk::DropDown::from_strings(&labels);
        select(&size, sizes.iter().position(|s| *s == settings.font_size));
        size.connect_selected_notify({
            let app = self.clone();
            move |choice| {
                let index = usize::try_from(choice.selected()).unwrap_or(0);
                if let Some(size) = sizes.get(index) {
                    app.change_settings(|settings| settings.font_size = *size);
                }
            }
        });
        row("Text size in the editor", &size);

        let option = |label: &str, hint: &str, on: bool, change: fn(&mut Settings, bool)| {
            let button = gtk::CheckButton::new();
            button.set_active(on);
            let app = self.clone();
            button.connect_toggled(move |button| {
                let on = button.is_active();
                app.change_settings(|settings| change(settings, on));
            });
            content.append(&explained(&button, label, hint));
        };
        option(
            "Wrap long lines",
            "Text never runs off the side of the editor.",
            settings.line_wrap,
            |s, on| s.line_wrap = on,
        );
        option(
            "Autosave",
            "Files are saved shortly after you stop typing.",
            settings.autosave,
            |s, on| s.autosave = on,
        );
        option(
            "Compile after every save",
            "The PDF follows your edits.",
            settings.compile_on_save,
            |s, on| s.compile_on_save = on,
        );
        option(
            "Show LaTeX build files",
            "Lists the build folder and files such as .aux and .log.",
            settings.show_build_files,
            |s, on| s.show_build_files = on,
        );

        let done = gtk::Button::with_label("Done");
        done.add_css_class("suggested-action");
        done.set_halign(gtk::Align::End);
        done.connect_clicked({
            let window = window.downgrade();
            move |_| {
                if let Some(window) = window.upgrade() {
                    window.close();
                }
            }
        });
        content.append(&done);
        window.set_content(Some(&content));
        window.set_default_widget(Some(&done));
        window.present();
    }
}
