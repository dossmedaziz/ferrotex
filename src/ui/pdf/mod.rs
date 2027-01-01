//! The panel with the PDF.

mod layout;
mod links;
mod renderer;
mod view;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib};

use super::ask::text;
use super::window::spacer;
use super::{App, icon_button, name_for_screen_readers};
use crate::latex::locate::ClickedText;
use crate::sync::Spot;
use layout::Position;
use view::PdfView;

/// At 100 %, a point is as large as it is on paper: 72 of them, or 96 pixels, make an inch.
const PIXELS_PER_POINT: f64 = 96.0 / 72.0;

/// Part of a page, in points from its top left corner.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Area {
    left: f64,
    top: f64,
    right: f64,
    bottom: f64,
}

impl Area {
    fn contains(&self, x: f64, y: f64) -> bool {
        (self.left..=self.right).contains(&x) && (self.top..=self.bottom).contains(&y)
    }
}

/// A place the reader wants to see the source of, in points from the top left corner of the page.
pub struct Picked {
    /// Counted from 1.
    pub page: u32,
    pub x: f64,
    pub y: f64,
    pub text: Option<ClickedText>,
}

/// How a search is going.
pub struct FindState {
    /// Counted from 1, or 0 when nothing was found so far.
    current: usize,
    total: usize,
    done: bool,
}

pub struct PdfPanel {
    pub root: gtk::Box,
    view: PdfView,
    pages: gtk::Stack,
    /// The name of the PDF, like the tab of a file.
    name: gtk::Label,
    name_tab: gtk::Box,
    actions: gtk::Box,
    tools: gtk::Box,
    previous: gtk::Button,
    next: gtk::Button,
    page: gtk::Entry,
    count: gtk::Label,
    zoom_out: gtk::Button,
    zoom: gtk::Label,
    zoom_in: gtk::Button,
    fit: gtk::ToggleButton,
    find: gtk::ToggleButton,
    export: gtk::Button,

    find_bar: gtk::Box,
    query: gtk::Entry,
    matches: gtk::Label,
    find_previous: gtk::Button,
    find_next: gtk::Button,
    find_close: gtk::Button,

    failure: gtk::Box,
    failure_text: gtk::Label,
    show_problems: gtk::Button,
    failed: Cell<bool>,
    /// The main file whose PDF is shown.
    shown: RefCell<String>,
    /// Where the reader was in each PDF.
    positions: RefCell<HashMap<String, Position>>,
    loading: Cell<u64>,
}

impl PdfPanel {
    pub fn new() -> Self {
        let entry = |label: &str| {
            let entry = gtk::Entry::new();
            name_for_screen_readers(&entry, label);
            entry
        };
        let toggle = |icon: &str, label: &str, tooltip: &str| {
            let toggle = gtk::ToggleButton::builder()
                .icon_name(icon)
                .tooltip_text(tooltip)
                .build();
            toggle.add_css_class("flat");
            name_for_screen_readers(&toggle, label);
            toggle
        };
        let query = entry("Search in PDF");
        query.set_placeholder_text(Some("Search in PDF"));
        query.set_hexpand(true);
        let page = entry("Page");
        page.set_width_chars(3);
        page.set_max_width_chars(4);
        page.set_input_purpose(gtk::InputPurpose::Digits);
        Self {
            root: gtk::Box::new(gtk::Orientation::Vertical, 0),
            view: PdfView::new(),
            pages: gtk::Stack::new(),
            name: gtk::Label::builder()
                .ellipsize(gtk::pango::EllipsizeMode::Middle)
                .build(),
            name_tab: gtk::Box::new(gtk::Orientation::Horizontal, 6),
            actions: gtk::Box::new(gtk::Orientation::Horizontal, 2),
            tools: gtk::Box::new(gtk::Orientation::Horizontal, 2),
            previous: icon_button("go-up-symbolic", "Previous page"),
            next: icon_button("go-down-symbolic", "Next page"),
            page,
            count: gtk::Label::new(None),
            zoom_out: icon_button("zoom-out-symbolic", "Zoom out (Ctrl+-)"),
            zoom: gtk::Label::builder().width_chars(5).build(),
            zoom_in: icon_button("zoom-in-symbolic", "Zoom in (Ctrl++)"),
            fit: toggle("zoom-fit-best-symbolic", "Fit width", "Fit width (Ctrl+0)"),
            find: toggle(
                "edit-find-symbolic",
                "Search in PDF",
                "Search in PDF (Ctrl+F)",
            ),
            export: icon_button("document-save-as-symbolic", "Export PDF"),
            find_bar: gtk::Box::new(gtk::Orientation::Horizontal, 4),
            query,
            matches: gtk::Label::new(None),
            find_previous: icon_button("go-up-symbolic", "Previous match (Shift+Enter)"),
            find_next: icon_button("go-down-symbolic", "Next match (Enter)"),
            find_close: icon_button("window-close-symbolic", "Close search"),
            failure: gtk::Box::new(gtk::Orientation::Horizontal, 8),
            failure_text: text(""),
            show_problems: gtk::Button::with_label("Show errors"),
            failed: Cell::new(false),
            shown: RefCell::default(),
            positions: RefCell::default(),
            loading: Cell::new(0),
        }
    }

    pub fn remember_position(&self) {
        if self.view.is_loaded() {
            let shown = self.shown.borrow().clone();
            self.positions
                .borrow_mut()
                .insert(shown, self.view.position());
        }
    }

    pub fn clear(&self) {
        self.show_nothing();
        self.shown.take();
        self.pages.set_visible_child_name("loading");
    }

    /// Prepares for the PDF of a main file. Gives a number to check that it is still wanted.
    pub fn start_loading(&self, key: &str) -> u64 {
        if *self.shown.borrow() != key {
            self.remember_position();
            self.close_find();
            self.view.clear();
            let position = self.positions.borrow().get(key).copied();
            self.view.set_position(position.unwrap_or_default());
            let name = Path::new(key).with_extension("pdf");
            let name = name.file_name().unwrap_or_default().to_string_lossy();
            self.name.set_label(&name);
            key.clone_into(&mut self.shown.borrow_mut());
        }
        self.loading.set(self.loading.get() + 1);
        self.loading.get()
    }

    pub fn is_current(&self, turn: u64) -> bool {
        self.loading.get() == turn
    }

    pub fn load(&self, bytes: Vec<u8>) -> Result<(), String> {
        self.view
            .load(bytes)
            .map_err(|error| error.message().to_owned())?;
        self.pages.set_visible_child_name("pdf");
        self.refresh();
        Ok(())
    }

    pub fn show_nothing(&self) {
        self.remember_position();
        self.loading.set(self.loading.get() + 1);
        self.close_find();
        self.view.clear();
        self.pages.set_visible_child_name("empty");
        self.refresh();
    }

    pub fn keep_or_show_nothing(&self) {
        if !self.view.is_loaded() {
            self.show_nothing();
        }
    }

    pub fn set_failed(&self, failed: bool) {
        self.failed.set(failed);
        self.refresh();
    }

    /// The button is only useful while the problems aren't on screen.
    pub fn show_problems_button(&self, show: bool) {
        self.show_problems.set_visible(show);
    }

    pub fn reveal(&self, spot: Spot) {
        self.view.reveal(spot);
    }

    /// Brings the bars in line with the PDF.
    fn refresh(&self) {
        let shown = self.view.is_loaded();
        self.name_tab.set_visible(shown);
        self.actions.set_visible(shown);
        self.tools.set_visible(shown);
        self.failure.set_visible(self.failed.get());
        let rest = if shown {
            "This is the last PDF without errors."
        } else {
            "There is no earlier PDF to show."
        };
        self.failure_text
            .set_label(&format!("Compile failed. {rest}"));
        let (page, count) = self.view.page();
        self.previous.set_sensitive(page > 1);
        self.next.set_sensitive(page < count);
        if !self.is_typing_page() {
            self.page.set_text(&page.to_string());
        }
        self.count.set_label(&format!("of {count}"));
        self.zoom
            .set_label(&format!("{:.0}%", self.view.scale() * 100.0));
        self.fit.set_active(self.view.fits_width());
    }

    fn is_typing_page(&self) -> bool {
        self.page.focus_child().is_some_and(|text| text.has_focus())
    }

    fn open_find(&self) {
        self.find_bar.set_visible(true);
        self.find.set_active(true);
        self.query.grab_focus();
        self.query.select_region(0, -1);
        if !self.query.text().is_empty() {
            self.view.search(&self.query.text());
        }
    }

    fn close_find(&self) {
        if self.find_bar.is_visible() {
            self.find_bar.set_visible(false);
            self.find.set_active(false);
            self.view.search("");
            self.view.grab_focus();
        }
    }

    fn show_matches(&self, state: &FindState) {
        self.matches.set_label(&match state {
            _ if self.query.text().is_empty() => String::new(),
            FindState {
                total: 0,
                done: true,
                ..
            } => "No matches".to_owned(),
            FindState { total: 0, .. } => "Searching…".to_owned(),
            FindState { current, total, .. } => format!("{current} of {total}"),
        });
    }

    fn assemble(&self) {
        let bar = &self.tools;
        for widget in [&self.previous, &self.next] {
            bar.append(widget);
        }
        self.page.add_css_class("numeric");
        self.count.add_css_class("numeric");
        self.zoom.add_css_class("numeric");
        self.count.set_margin_start(4);
        bar.append(&self.page);
        bar.append(&self.count);
        bar.append(&spacer());
        bar.append(&self.zoom_out);
        bar.append(&self.zoom);
        bar.append(&self.zoom_in);
        bar.append(&self.fit);
        bar.add_css_class("tool-bar");
        self.name_tab.add_css_class("single-tab");
        self.name_tab
            .append(&gtk::Image::from_icon_name("texdesk-pdf"));
        self.name_tab.append(&self.name);
        self.actions.append(&self.find);
        self.actions.append(&self.export);
        self.actions.add_css_class("tab-actions");
        let top = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        top.add_css_class("tab-row");
        top.append(&self.name_tab);
        top.append(&spacer());
        top.append(&self.actions);

        self.find_bar.add_css_class("find-bar");
        self.find_bar.set_visible(false);
        self.matches.add_css_class("dim-label");
        self.matches.add_css_class("numeric");
        self.find_bar.append(&self.query);
        self.find_bar.append(&self.matches);
        self.find_bar.append(&self.find_previous);
        self.find_bar.append(&self.find_next);
        self.find_bar.append(&self.find_close);

        self.failure.add_css_class("banner");
        self.failure
            .append(&gtk::Image::from_icon_name("dialog-warning-symbolic"));
        self.failure_text.set_hexpand(true);
        self.failure.append(&self.failure_text);
        self.failure.append(&self.show_problems);

        let scroller = gtk::ScrolledWindow::builder()
            .hexpand(true)
            .vexpand(true)
            .child(&self.view)
            .build();
        let empty = gtk::Label::builder()
            .label("Press Ctrl+Enter to compile and see the PDF here.")
            .wrap(true)
            .justify(gtk::Justification::Center)
            .build();
        empty.add_css_class("dim-label");
        let nothing = gtk::Box::new(gtk::Orientation::Vertical, 0);
        self.pages.add_named(&nothing, Some("loading"));
        self.pages.add_named(&empty, Some("empty"));
        self.pages.add_named(&scroller, Some("pdf"));
        self.pages.set_vexpand(true);

        self.root.append(&top);
        self.root.append(bar);
        self.root.append(&self.find_bar);
        self.root.append(&self.failure);
        self.root.append(&self.pages);
        self.root.set_size_request(320, -1);
        self.refresh();
    }
}

impl App {
    pub fn connect_pdf(self: &Rc<Self>) {
        let panel = &self.pdf;
        panel.assemble();
        panel.view.on_moved({
            let app = Rc::downgrade(self);
            move |()| {
                // The layout may be changing right now, and the bars take part in it.
                let app = app.clone();
                glib::idle_add_local_once(move || {
                    if let Some(app) = app.upgrade() {
                        app.pdf.refresh();
                    }
                });
            }
        });
        panel.view.on_found({
            let app = Rc::downgrade(self);
            move |state| {
                if let Some(app) = app.upgrade() {
                    app.pdf.show_matches(&state);
                }
            }
        });
        panel.view.on_picked({
            let app = Rc::downgrade(self);
            move |picked| {
                if let Some(app) = app.upgrade() {
                    app.show_in_editor(picked);
                }
            }
        });

        let on_click = |button: &gtk::Button, action: fn(&Rc<Self>)| {
            let app = self.clone();
            button.connect_clicked(move |_| action(&app));
        };
        on_click(&panel.previous, |app| {
            app.pdf
                .view
                .go_to_page(app.pdf.view.page().0.saturating_sub(1));
        });
        on_click(&panel.next, |app| {
            app.pdf.view.go_to_page(app.pdf.view.page().0 + 1)
        });
        on_click(&panel.zoom_out, |app| app.pdf.view.zoom(-1.0));
        on_click(&panel.zoom_in, |app| app.pdf.view.zoom(1.0));
        on_click(&panel.export, Self::export_pdf);
        on_click(&panel.show_problems, Self::open_problems);
        on_click(&panel.find_previous, |app| app.pdf.view.step(false));
        on_click(&panel.find_next, |app| app.pdf.view.step(true));
        on_click(&panel.find_close, |app| app.pdf.close_find());
        panel.fit.connect_clicked({
            let app = self.clone();
            move |_| {
                app.pdf.view.fit_width();
                app.pdf.refresh();
            }
        });
        panel.find.connect_clicked({
            let app = self.clone();
            move |button| {
                if button.is_active() {
                    app.pdf.open_find();
                } else {
                    app.pdf.close_find();
                }
            }
        });
        panel.query.connect_changed({
            let app = self.clone();
            move |query| app.pdf.view.search(&query.text())
        });
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        keys.connect_key_pressed({
            let app = self.clone();
            move |_, key, _, modifiers| {
                let shift = modifiers.contains(gdk::ModifierType::SHIFT_MASK);
                let in_query = app.pdf.query.focus_child().is_some();
                match key {
                    gdk::Key::Escape => app.pdf.close_find(),
                    gdk::Key::Return | gdk::Key::KP_Enter if in_query => {
                        app.pdf.view.step(!shift);
                    }
                    _ => return glib::Propagation::Proceed,
                }
                glib::Propagation::Stop
            }
        });
        panel.find_bar.add_controller(keys);
        self.connect_page_field();
    }

    fn connect_page_field(self: &Rc<Self>) {
        let page = &self.pdf.page;
        let go = |app: &Rc<Self>| {
            if let Ok(number) = app.pdf.page.text().trim().parse::<usize>() {
                app.pdf.view.go_to_page(number);
            }
        };
        page.connect_activate({
            let app = self.clone();
            move |page| {
                go(&app);
                // Stay ready for another number.
                page.select_region(0, -1);
            }
        });
        let focus = gtk::EventControllerFocus::new();
        focus.connect_enter({
            let page = page.downgrade();
            move |_| {
                // Select it, so that typing never adds digits to the current page number.
                let page = page.clone();
                glib::idle_add_local_once(move || {
                    if let Some(page) = page.upgrade() {
                        page.select_region(0, -1);
                    }
                });
            }
        });
        focus.connect_leave({
            let app = self.clone();
            move |_| {
                go(&app);
                app.pdf.page.select_region(0, 0);
                app.pdf.refresh();
            }
        });
        page.add_controller(focus);
    }

    /// Handles a shortcut with Ctrl while the PDF has the focus.
    pub fn pdf_shortcut(&self, key: gdk::Key) -> bool {
        let panel = &self.pdf;
        if !panel.view.is_loaded() {
            return false;
        }
        match key {
            gdk::Key::f | gdk::Key::F => panel.open_find(),
            gdk::Key::plus | gdk::Key::equal | gdk::Key::KP_Add => panel.view.zoom(1.0),
            gdk::Key::minus | gdk::Key::KP_Subtract => panel.view.zoom(-1.0),
            gdk::Key::_0 | gdk::Key::KP_0 => panel.view.fit_width(),
            _ => return false,
        }
        true
    }
}
