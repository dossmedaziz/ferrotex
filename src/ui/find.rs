//! Searching and replacing in a text.

use std::cell::Cell;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib};
use sourceview5::prelude::*;

use super::icon_button;

#[derive(Clone)]
pub struct FindBar {
    pub root: gtk::Box,
    view: sourceview5::View,
    query: gtk::Entry,
    replacement: gtk::Entry,
    count: gtk::Label,
    context: sourceview5::SearchContext,
    updating: Rc<Cell<bool>>,
}

impl FindBar {
    pub fn new(view: &sourceview5::View, can_replace: bool) -> Self {
        let settings = sourceview5::SearchSettings::new();
        settings.set_wrap_around(true);
        let buffer = view.buffer().downcast::<sourceview5::Buffer>();
        let buffer = buffer.unwrap_or_else(|_| sourceview5::Buffer::new(None));
        let context = sourceview5::SearchContext::new(&buffer, Some(&settings));
        context.set_highlight(false);

        let field = |hint: &str| {
            let entry = gtk::Entry::builder().placeholder_text(hint).build();
            entry.set_width_chars(16);
            entry.set_hexpand(true);
            super::name_for_screen_readers(&entry, hint);
            entry
        };
        let bar = Self {
            root: gtk::Box::new(gtk::Orientation::Vertical, 6),
            view: view.clone(),
            query: field("Find"),
            replacement: field("Replace with"),
            count: gtk::Label::new(None),
            context,
            updating: Rc::default(),
        };
        bar.root.add_css_class("find-bar");
        bar.root.set_visible(false);
        bar.count.add_css_class("dim-label");
        bar.count.add_css_class("numeric");

        let previous = icon_button("go-up-symbolic", "Previous match (Shift+Enter)");
        let next = icon_button("go-down-symbolic", "Next match (Enter)");
        let close = icon_button("window-close-symbolic", "Close search (Escape)");
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        row.append(&bar.query);
        row.append(&bar.count);
        row.append(&previous);
        row.append(&next);
        let option = |label: &str, tooltip: &str| {
            let toggle = gtk::ToggleButton::builder()
                .label(label)
                .tooltip_text(tooltip)
                .build();
            toggle.add_css_class("flat");
            row.append(&toggle);
            toggle
        };
        let case = option("Aa", "Match case");
        let word = option("“W”", "Whole words");
        let regex = option(".*", "Regular expression");
        row.append(&close);
        bar.root.append(&row);

        case.connect_toggled({
            let settings = settings.clone();
            move |toggle| settings.set_case_sensitive(toggle.is_active())
        });
        word.connect_toggled({
            let settings = settings.clone();
            move |toggle| settings.set_at_word_boundaries(toggle.is_active())
        });
        regex.connect_toggled({
            let (bar, settings) = (bar.clone(), settings.clone());
            move |toggle| {
                settings.set_regex_enabled(toggle.is_active());
                bar.search();
            }
        });
        previous.connect_clicked({
            let bar = bar.clone();
            move |_| bar.step(false)
        });
        next.connect_clicked({
            let bar = bar.clone();
            move |_| bar.step(true)
        });
        close.connect_clicked({
            let bar = bar.clone();
            move |_| bar.close()
        });
        bar.query.connect_changed({
            let bar = bar.clone();
            move |_| {
                bar.search();
                if !bar.updating.get() {
                    bar.first();
                }
            }
        });
        bar.context.connect_occurrences_count_notify({
            let bar = bar.clone();
            move |_| bar.show_count()
        });
        view.buffer().connect_mark_set({
            let bar = bar.clone();
            move |_, _, mark| {
                // Counting uses marks of its own, which must not start another count.
                if bar.root.is_visible() && mark.name().is_some_and(|name| name == "insert") {
                    bar.show_count();
                }
            }
        });
        if can_replace {
            bar.root.append(&bar.replace_row());
        }
        bar.connect_keys();
        bar
    }

    fn replace_row(&self) -> gtk::Box {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        let one = gtk::Button::with_label("Replace");
        let all = gtk::Button::with_label("Replace all");
        row.append(&self.replacement);
        row.append(&one);
        row.append(&all);
        one.connect_clicked({
            let bar = self.clone();
            move |_| bar.replace()
        });
        self.replacement.connect_activate({
            let bar = self.clone();
            move |_| bar.replace()
        });
        all.connect_clicked({
            let bar = self.clone();
            move |_| {
                bar.replace_all();
            }
        });
        row
    }

    fn connect_keys(&self) {
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        keys.connect_key_pressed({
            let bar = self.clone();
            move |_, key, _, modifiers| {
                let shift = modifiers.contains(gdk::ModifierType::SHIFT_MASK);
                let in_query = bar.query.has_focus() || bar.query.focus_child().is_some();
                match key {
                    gdk::Key::Escape => bar.close(),
                    gdk::Key::Return | gdk::Key::KP_Enter if in_query => bar.step(!shift),
                    _ => return glib::Propagation::Proceed,
                }
                glib::Propagation::Stop
            }
        });
        self.root.add_controller(keys);
    }

    /// Opens the bar, with the selected text as the thing to look for.
    pub fn open(&self) {
        let buffer = self.view.buffer();
        if let Some((from, to)) = buffer.selection_bounds()
            && from.line() == to.line()
        {
            self.updating.set(true);
            self.query.set_text(&buffer.text(&from, &to, true));
            self.updating.set(false);
        }
        self.root.set_visible(true);
        self.context.set_highlight(true);
        self.query.grab_focus();
        self.query.select_region(0, -1);
        self.show_count();
    }

    pub fn close(&self) {
        self.context.set_highlight(false);
        self.root.set_visible(false);
        self.view.grab_focus();
    }

    fn search(&self) {
        let settings = self.context.settings();
        let text = self.query.text();
        let text = if settings.is_regex_enabled() {
            text
        } else {
            sourceview5::utils_unescape_search_text(&text)
        };
        settings.set_search_text((!text.is_empty()).then_some(text.as_str()));
        self.show_count();
    }

    /// Goes to the first match at or after the cursor.
    fn first(&self) {
        let buffer = self.view.buffer();
        let start = buffer.selection_bounds().map_or_else(
            || buffer.iter_at_mark(&buffer.get_insert()),
            |(from, _)| from,
        );
        if let Some((from, to, _)) = self.context.forward(&start) {
            self.show(&from, &to);
        }
    }

    pub fn step(&self, forward: bool) {
        let buffer = self.view.buffer();
        let cursor = buffer.iter_at_mark(&buffer.get_insert());
        let (start, end) = buffer.selection_bounds().unwrap_or((cursor, cursor));
        let found = if forward {
            self.context.forward(&end)
        } else {
            self.context.backward(&start)
        };
        if let Some((from, to, _)) = found {
            self.show(&from, &to);
        }
    }

    fn show(&self, from: &gtk::TextIter, to: &gtk::TextIter) {
        let buffer = self.view.buffer();
        buffer.select_range(to, from);
        self.view
            .scroll_to_mark(&buffer.get_insert(), 0.1, false, 0.0, 0.0);
    }

    fn show_count(&self) {
        let wrong = self.context.regex_error().is_some();
        let count = self.context.occurrences_count();
        let buffer = self.view.buffer();
        let current = buffer
            .selection_bounds()
            .map_or(0, |(from, to)| self.context.occurrence_position(&from, &to));
        self.count.set_label(&match count {
            _ if wrong => "Not a valid expression".to_owned(),
            _ if self.query.text().is_empty() || count < 0 => String::new(),
            0 => "No matches".to_owned(),
            _ if current > 0 => format!("{current} of {count}"),
            1 => "1 match".to_owned(),
            _ => format!("{count} matches"),
        });
    }

    /// Replaces the selected match, or goes to the next one if none is selected.
    fn replace(&self) {
        if let Some((mut from, mut to)) = self.view.buffer().selection_bounds()
            && self.context.occurrence_position(&from, &to) > 0
        {
            // This fails when the replacement refers to a group that doesn't exist.
            let text = self.replacement.text();
            if let Err(error) = self.context.replace(&mut from, &mut to, &text) {
                self.count.set_label(&error.to_string());
                return;
            }
        }
        self.step(true);
    }

    fn replace_all(&self) {
        match self.context.replace_all(&self.replacement.text()) {
            Ok(_) => self.show_count(),
            Err(error) => self.count.set_label(&error.to_string()),
        }
    }
}
