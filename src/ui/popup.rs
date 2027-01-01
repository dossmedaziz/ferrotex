//! The list of suggestions below the cursor.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use gtk::prelude::*;
use gtk::{gdk, glib, pango};

use super::App;
use super::documents::{Tab, Text, TextTab};
use crate::latex::complete::{Kind, Suggestions, insertion, suggest};

const PAGE: i32 = 8;

/// Why the suggestions are looked up.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Reason {
    /// The cursor moved or text was deleted, which can only change a list that is open.
    Moved,
    Typed,
    /// The user pressed Ctrl+Space.
    Asked,
}

pub struct Popup {
    popover: gtk::Popover,
    list: gtk::ListBox,
    scroller: gtk::ScrolledWindow,
    info: gtk::Label,
    latex: bool,
    shown: RefCell<Option<Suggestions>>,
    /// A look-up that happens as soon as the current key is dealt with.
    pending: Rc<Cell<Option<Reason>>>,
    owner: RefCell<Weak<Tab>>,
    app: RefCell<Weak<App>>,
    asked: Cell<bool>,
    /// Text is being inserted by choosing a suggestion.
    inserting: Cell<bool>,
}

impl Popup {
    pub fn new(view: &sourceview5::View, latex: bool) -> Self {
        let list = gtk::ListBox::new();
        list.set_selection_mode(gtk::SelectionMode::Browse);
        list.set_can_focus(false);
        let scroller = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .propagate_natural_width(true)
            .max_content_height(230)
            .child(&list)
            .build();
        let info = gtk::Label::builder()
            .wrap(true)
            .max_width_chars(44)
            .xalign(0.0)
            .visible(false)
            .build();
        info.add_css_class("suggestion-info");
        let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
        column.append(&scroller);
        column.append(&info);
        let popover = gtk::Popover::builder()
            .child(&column)
            .autohide(false)
            .has_arrow(false)
            .can_focus(false)
            .position(gtk::PositionType::Bottom)
            .halign(gtk::Align::Start)
            .build();
        popover.add_css_class("suggestions");
        popover.set_parent(view);
        view.connect_destroy({
            let popover = popover.clone();
            move |_| popover.unparent()
        });
        Self {
            popover,
            list,
            scroller,
            info,
            latex,
            shown: RefCell::default(),
            pending: Rc::default(),
            owner: RefCell::default(),
            app: RefCell::default(),
            asked: Cell::new(false),
            inserting: Cell::new(false),
        }
    }

    pub fn is_latex(&self) -> bool {
        self.latex
    }

    pub fn connect(&self, app: &Rc<App>, doc: &TextTab) {
        *self.owner.borrow_mut() = Rc::downgrade(&doc.0);
        *self.app.borrow_mut() = Rc::downgrade(app);
        let owner = Rc::downgrade(&doc.0);
        doc.buffer.connect_cursor_position_notify(move |_| {
            if let Some(tab) = owner.upgrade()
                && let Some(text) = tab.text()
                && text.popup.is_open()
            {
                text.popup.look_up_soon(Reason::Moved);
            }
        });
        self.list.connect_row_activated({
            let (app, owner) = (Rc::downgrade(app), Rc::downgrade(&doc.0));
            move |_, _| {
                if let (Some(app), Some(tab)) = (app.upgrade(), owner.upgrade())
                    && let Some(text) = tab.text()
                {
                    text.popup.accept(&app, text);
                }
            }
        });
        self.list.connect_row_selected({
            let owner = Rc::downgrade(&doc.0);
            move |_, row| {
                if let Some(tab) = owner.upgrade()
                    && let Some(text) = tab.text()
                {
                    text.popup.show_info(row);
                }
            }
        });
    }

    fn is_open(&self) -> bool {
        self.shown.borrow().is_some()
    }

    pub fn close(&self) {
        self.pending.set(None);
        self.asked.set(false);
        if self.shown.take().is_some() {
            self.popover.popdown();
        }
    }

    /// Something was typed at the cursor.
    pub fn typed(&self) {
        if self.latex && !self.inserting.get() {
            self.look_up_soon(Reason::Typed);
        }
    }

    pub fn ask(&self, app: &Rc<App>) {
        if self.latex {
            app.refresh_index();
            self.asked.set(true);
            self.look_up_soon(Reason::Asked);
        }
    }

    /// The project's names were read again.
    pub fn index_changed(&self) {
        if self.is_open() || self.asked.get() {
            self.look_up_soon(Reason::Moved);
        } else if self.latex && self.waits_for_names() {
            self.look_up_soon(Reason::Typed);
        }
    }

    /// Whether the cursor is right after an opening brace, where a list could have been empty
    /// because the names weren't known yet.
    fn waits_for_names(&self) -> bool {
        let owner = self.owner.borrow().upgrade();
        owner
            .as_ref()
            .and_then(|tab| tab.text())
            .is_some_and(|text| {
                let mut cursor = text.buffer.iter_at_mark(&text.buffer.get_insert());
                text.view.has_focus() && cursor.backward_char() && cursor.char() == '{'
            })
    }

    fn look_up_soon(&self, reason: Reason) {
        let waiting = self.pending.get();
        self.pending
            .set(Some(waiting.map_or(reason, |old| old.max(reason))));
        if waiting.is_some() {
            return;
        }
        let owner = self.owner.borrow().clone();
        glib::idle_add_local_full(glib::Priority::HIGH_IDLE, move || {
            if let Some(tab) = owner.upgrade()
                && let Some(text) = tab.text()
                && let Some(reason) = text.popup.pending.take()
            {
                text.popup.look_up(text, reason);
            }
            glib::ControlFlow::Break
        });
    }

    fn look_up(&self, text: &Text, reason: Reason) {
        let Some(app) = self.app.borrow().upgrade() else {
            return;
        };
        let buffer = &text.buffer;
        let cursor = buffer.iter_at_mark(&buffer.get_insert());
        let before = buffer.text(&buffer.start_iter(), &cursor, true);
        let index = app.index.borrow().clone();
        let found = (!buffer.has_selection())
            .then(|| suggest(&before, &index, self.asked.get()))
            .flatten();
        // Moving the cursor to another word closes the list.
        let same_word = |old: &Suggestions, new: &Suggestions| {
            new.typed.starts_with(&old.typed) || old.typed.starts_with(&new.typed)
        };
        let keep = match (&found, &*self.shown.borrow(), reason) {
            (Some(new), Some(old), Reason::Moved) => same_word(old, new),
            (Some(_), _, _) => true,
            (None, _, _) => false,
        };
        if reason == Reason::Typed && before.ends_with(['\\', '{', ',']) {
            app.refresh_index();
        }
        match found {
            Some(found) if keep => self.show(text, &cursor, found),
            _ => self.close(),
        }
    }

    fn show(&self, text: &Text, cursor: &gtk::TextIter, found: Suggestions) {
        let unchanged = self.shown.borrow().as_ref() == Some(&found);
        let mut start = *cursor;
        start.backward_chars(i32::try_from(found.typed.chars().count()).unwrap_or(0));
        if !unchanged {
            while let Some(row) = self.list.row_at_index(0) {
                self.list.remove(&row);
            }
            for option in &found.options {
                self.list.append(&row(&option.label, &option.detail));
            }
        }
        *self.shown.borrow_mut() = Some(found);
        if !unchanged {
            self.list.select_row(self.list.row_at_index(0).as_ref());
            self.scroller.vadjustment().set_value(0.0);
        }
        let place = text.view.iter_location(&start);
        let window = gtk::TextWindowType::Widget;
        let (x, y) = text
            .view
            .buffer_to_window_coords(window, place.x(), place.y());
        let place = gdk::Rectangle::new(x, y, 1, place.height());
        self.popover.set_pointing_to(Some(&place));
        self.popover.popup();
    }

    fn show_info(&self, row: Option<&gtk::ListBoxRow>) {
        let shown = self.shown.borrow();
        let index = row.and_then(|row| usize::try_from(row.index()).ok());
        let info = index
            .zip(shown.as_ref())
            .and_then(|(index, shown)| shown.options.get(index))
            .map_or("", |option| option.info.as_str());
        self.info.set_label(info);
        self.info.set_visible(!info.is_empty());
    }

    /// Handles a key while the list is open. Gives true when the editor shouldn't get it.
    pub fn on_key(&self, app: &Rc<App>, text: &Text, key: gdk::Key, shift: bool) -> bool {
        if !self.is_open() {
            return false;
        }
        match key {
            gdk::Key::Down | gdk::Key::KP_Down => self.step(1),
            gdk::Key::Up | gdk::Key::KP_Up => self.step(-1),
            gdk::Key::Page_Down => self.step(PAGE),
            gdk::Key::Page_Up => self.step(-PAGE),
            gdk::Key::Escape => self.close(),
            gdk::Key::Tab if !shift => self.accept(app, text),
            gdk::Key::Return | gdk::Key::KP_Enter if !shift => {
                if self.is_finished() {
                    // The command is already there in full, so Enter starts a new line.
                    self.close();
                    return false;
                }
                self.accept(app, text);
            }
            _ => return false,
        }
        true
    }

    fn selected(&self) -> Option<usize> {
        usize::try_from(self.list.selected_row()?.index()).ok()
    }

    fn is_finished(&self) -> bool {
        let shown = self.shown.borrow();
        let option = shown
            .as_ref()
            .zip(self.selected())
            .and_then(|(shown, index)| Some((shown, shown.options.get(index)?)));
        option.is_some_and(|(shown, option)| {
            option.kind == Kind::Command && option.label == shown.typed
        })
    }

    fn step(&self, by: i32) {
        let count = self.shown.borrow().as_ref().map_or(0, |s| s.options.len());
        let last = i32::try_from(count).unwrap_or(0) - 1;
        let current = self.list.selected_row().map_or(0, |row| row.index());
        let next = match current + by {
            next if by.abs() == 1 && next < 0 => last,
            next if by.abs() == 1 && next > last => 0,
            next => next.clamp(0, last.max(0)),
        };
        let Some(row) = self.list.row_at_index(next) else {
            return;
        };
        self.list.select_row(Some(&row));
        // The list never has the focus, so it doesn't scroll by itself.
        if let Some(bounds) = row.compute_bounds(&self.list) {
            let (top, bottom) = (
                f64::from(bounds.y()),
                f64::from(bounds.y() + bounds.height()),
            );
            self.scroller.vadjustment().clamp_page(top, bottom);
        }
    }

    /// Inserts the selected suggestion.
    fn accept(&self, app: &Rc<App>, text: &Text) {
        let choice = self.selected().and_then(|index| {
            let shown = self.shown.borrow();
            let shown = shown.as_ref()?;
            Some((shown.typed.clone(), shown.options.get(index)?.clone()))
        });
        self.close();
        let Some((typed, chosen)) = choice else {
            return;
        };
        let buffer = &text.buffer;
        let cursor = buffer.iter_at_mark(&buffer.get_insert());
        let before = buffer.text(&buffer.start_iter(), &cursor, true);
        let content = text.content();
        let result = insertion(&content, before.len(), &typed, &chosen);
        let count = |text: &str| i32::try_from(text.chars().count()).unwrap_or(0);
        let start = count(&content[..result.replace.start]);
        let end = start + count(&content[result.replace.clone()]);

        self.inserting.set(true);
        buffer.begin_user_action();
        let (mut from, mut to) = (buffer.iter_at_offset(start), buffer.iter_at_offset(end));
        buffer.delete(&mut from, &mut to);
        text.fields.insert(buffer, &from, &result.pieces);
        buffer.end_user_action();
        self.inserting.set(false);
        if result.suggest_again {
            app.refresh_index();
            self.look_up_soon(Reason::Typed);
        }
    }
}

fn row(label: &str, detail: &str) -> gtk::Box {
    let name = gtk::Label::builder().label(label).xalign(0.0).build();
    name.add_css_class("monospace");
    name.set_hexpand(true);
    let detail = gtk::Label::builder()
        .label(detail)
        .ellipsize(pango::EllipsizeMode::End)
        .max_width_chars(28)
        .build();
    detail.add_css_class("dim-label");
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 16);
    row.append(&name);
    row.append(&detail);
    row
}
