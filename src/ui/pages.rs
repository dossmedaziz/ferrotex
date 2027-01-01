//! The screen without a project.

use std::rc::Rc;

use adw::prelude::*;
use gtk::pango;

use super::ask::text;
use super::{App, icon_button, name_for_screen_readers};
use crate::recent::RecentProject;

pub struct Welcome {
    pub root: gtk::Box,
    create: gtk::Button,
    open: gtk::Button,
    settings: gtk::Button,
    recent_title: gtk::Label,
    recent: gtk::ListBox,
}

/// Something to start with, which looks like a link.
fn start_button(icon: &str, label: &str, tooltip: &str) -> gtk::Button {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    row.append(&gtk::Image::from_icon_name(icon));
    row.append(&gtk::Label::new(Some(label)));
    let button = gtk::Button::builder()
        .child(&row)
        .tooltip_text(tooltip)
        .halign(gtk::Align::Start)
        .build();
    button.add_css_class("link-button");
    button
}

impl Welcome {
    pub fn new() -> Self {
        let title = text(crate::APP_NAME);
        title.add_css_class("welcome-title");
        let subtitle = text("Write LaTeX in ordinary folders on your computer.");
        subtitle.add_css_class("welcome-subtitle");
        let start_title = text("Start");
        start_title.add_css_class("welcome-section");
        let create = start_button(
            "document-new-symbolic",
            "New project…",
            "New project (Ctrl+N)",
        );
        let open = start_button(
            "folder-open-symbolic",
            "Open folder…",
            "Open folder (Ctrl+O)",
        );
        let settings = start_button("texdesk-settings-symbolic", "Settings", "Settings (Ctrl+,)");

        let recent_title = text("Recent");
        recent_title.add_css_class("welcome-section");
        let recent = gtk::ListBox::new();
        recent.set_selection_mode(gtk::SelectionMode::None);
        recent.add_css_class("recent");
        name_for_screen_readers(&recent, "Recent projects");

        let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
        column.add_css_class("welcome");
        column.append(&title);
        column.append(&subtitle);
        column.append(&start_title);
        column.append(&create);
        column.append(&open);
        column.append(&settings);
        column.append(&recent_title);
        column.append(&recent);
        let clamp = adw::Clamp::builder()
            .maximum_size(720)
            .child(&column)
            .build();
        let scroller = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .child(&clamp)
            .build();
        let header = adw::HeaderBar::new();
        header.add_css_class("flat");
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.append(&header);
        root.append(&scroller);
        Self {
            root,
            create,
            open,
            settings,
            recent_title,
            recent,
        }
    }
}

impl App {
    pub fn connect_welcome(self: &Rc<Self>) {
        let welcome = &self.window.welcome;
        let on_click = |button: &gtk::Button, action: fn(&Rc<Self>)| {
            let app = self.clone();
            button.connect_clicked(move |_| action(&app));
        };
        on_click(&welcome.create, Self::show_new_project);
        on_click(&welcome.open, Self::open_folder);
        on_click(&welcome.settings, Self::show_settings_window);
    }

    /// Lists the recent projects again.
    pub async fn refresh_recent(self: &Rc<Self>) {
        let projects = match self.background(|core| Ok(core.recent_projects())).await {
            Ok(projects) => projects,
            Err(error) => return self.report(&error),
        };
        let welcome = &self.window.welcome;
        while let Some(row) = welcome.recent.row_at_index(0) {
            welcome.recent.remove(&row);
        }
        welcome.recent.set_visible(!projects.is_empty());
        welcome.recent_title.set_visible(!projects.is_empty());
        for project in projects {
            welcome.recent.append(&self.recent_row(project));
        }
    }

    fn recent_row(self: &Rc<Self>, project: RecentProject) -> gtk::ListBoxRow {
        let RecentProject {
            name,
            path,
            available,
        } = project;
        let line = |label: &str| {
            let label = gtk::Label::builder().label(label).xalign(0.0).build();
            label.set_ellipsize(pango::EllipsizeMode::Middle);
            label
        };
        let place = line(&if available {
            path.clone()
        } else {
            format!("Not found: {path}")
        });
        place.add_css_class("project-path");
        let title = line(&name);
        title.add_css_class("project-name");
        let names = gtk::Box::new(gtk::Orientation::Horizontal, 14);
        names.append(&title);
        names.append(&place);
        let open = gtk::Button::builder()
            .child(&names)
            .hexpand(true)
            .sensitive(available)
            .tooltip_text(&path)
            .build();
        open.add_css_class("link-button");
        let forget = icon_button(
            "window-close-symbolic",
            &format!("Remove {name} from this list"),
        );
        forget.set_tooltip_text(Some("Remove from this list. The folder stays where it is."));
        forget.set_valign(gtk::Align::Center);

        open.connect_clicked({
            let (app, path) = (self.clone(), path.clone());
            move |_| app.open_recent(path.clone())
        });
        forget.connect_clicked({
            let app = self.clone();
            move |_| {
                let path = path.clone();
                app.spawn(async move |app| {
                    if let Err(error) = app.background(move |core| core.forget_recent(&path)).await
                    {
                        app.report(&error);
                    }
                    app.refresh_recent().await;
                });
            }
        });
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        row.append(&open);
        row.append(&forget);
        gtk::ListBoxRow::builder()
            .child(&row)
            .activatable(false)
            .focusable(false)
            .build()
    }
}
