//! The list of files on the left.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, gio, glib, pango};

use super::documents::file_icon;
use super::window::Menu;
use super::{App, icon_button, name_for_screen_readers};
use crate::files::{Entry, EntryKind, Tree};
use crate::paths::{base_name, moved, parent_of};

/// Folders are this much further to the right than the folder they are in.
const INDENT: i32 = 12;

/// One line of the list. The entry's children are left out.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Row {
    entry: Entry,
    depth: i32,
}

struct RowWidget {
    /// A line for each folder that the entry is in.
    guides: gtk::Box,
    /// An arrow for folders, and the kind of file for files.
    icon: gtk::Image,
    is_folder: Cell<bool>,
    name: gtk::Label,
    line: gtk::Box,
}

pub struct FileTree {
    pub root: gtk::Box,
    new_file: gtk::Button,
    new_folder: gtk::Button,
    build_files: gtk::ToggleButton,
    list: gtk::ListView,
    selection: gtk::SingleSelection,
    model: gio::ListStore,
    note: gtk::Label,
    menu: gtk::Popover,
    naming: gtk::Popover,
    files: RefCell<Option<Tree>>,
    open: RefCell<HashSet<String>>,
    /// The widgets of the lines that are on screen, by path.
    shown: Rc<RefCell<HashMap<String, Rc<RowWidget>>>>,
    /// Selected again as soon as it is listed.
    wanted: RefCell<Option<String>>,
    show_build_files: Cell<bool>,
}

#[derive(Clone)]
enum Naming {
    File(String),
    Folder(String),
    Rename(Entry),
}

impl FileTree {
    pub fn new() -> Self {
        let model = gio::ListStore::new::<glib::BoxedAnyObject>();
        let selection = gtk::SingleSelection::builder()
            .model(&model)
            .autoselect(false)
            .can_unselect(true)
            .build();
        let list = gtk::ListView::builder().model(&selection).build();
        list.add_css_class("navigation-sidebar");
        name_for_screen_readers(&list, "Project files");
        let popover = |class: &str| {
            let popover = gtk::Popover::builder()
                .position(gtk::PositionType::Bottom)
                .has_arrow(class != "menu")
                .build();
            popover.add_css_class(class);
            popover
        };
        let note = super::ask::text("");
        note.add_css_class("dim-label");
        note.add_css_class("panel-note");
        Self {
            root: gtk::Box::new(gtk::Orientation::Vertical, 0),
            new_file: icon_button("document-new-symbolic", "New file"),
            new_folder: icon_button("folder-new-symbolic", "New folder"),
            build_files: gtk::ToggleButton::builder()
                .icon_name("view-reveal-symbolic")
                .build(),
            list,
            selection,
            model,
            note,
            menu: popover("menu"),
            naming: popover("naming"),
            files: RefCell::default(),
            open: RefCell::default(),
            shown: Rc::default(),
            wanted: RefCell::default(),
            show_build_files: Cell::new(false),
        }
    }

    pub fn clear(&self) {
        self.files.take();
        self.open.borrow_mut().clear();
        self.wanted.take();
        self.refresh();
    }

    pub fn set_files(&self, files: Tree) {
        *self.files.borrow_mut() = Some(files);
    }

    pub fn set_open(&self, path: &str, open: bool) {
        if open && !path.is_empty() {
            self.open.borrow_mut().insert(path.to_owned());
        } else {
            self.open.borrow_mut().remove(path);
        }
        self.refresh();
    }

    pub fn follow_rename(&self, from: &str, to: &str) {
        let open = self.open.take();
        *self.open.borrow_mut() = open.iter().map(|path| moved(path, from, to)).collect();
        *self.wanted.borrow_mut() = Some(to.to_owned());
    }

    fn row(&self, index: u32) -> Option<Row> {
        let item = self
            .model
            .item(index)
            .and_downcast::<glib::BoxedAnyObject>()?;
        let row = item.borrow::<Row>().clone();
        Some(row)
    }

    fn rows(&self) -> Vec<Row> {
        (0..self.model.n_items())
            .filter_map(|index| self.row(index))
            .collect()
    }

    fn index_of(&self, path: &str) -> Option<u32> {
        (0..self.model.n_items()).find(|index| {
            let item = self
                .model
                .item(*index)
                .and_downcast::<glib::BoxedAnyObject>();
            item.is_some_and(|item| item.borrow::<Row>().entry.path == path)
        })
    }

    fn selected(&self) -> Option<Row> {
        self.row(self.selection.selected())
    }

    /// Selects a file. If it isn't listed yet, it is selected once it is.
    pub fn select(&self, path: Option<&str>) {
        *self.wanted.borrow_mut() = path.map(str::to_owned);
        let index = path.and_then(|path| self.index_of(path));
        self.selection
            .set_selected(index.unwrap_or(gtk::INVALID_LIST_POSITION));
    }

    /// The folder that new files go into: the selected one, or the one the selected file is in.
    fn target(&self) -> String {
        self.selected()
            .map(|row| folder_of(&row.entry))
            .unwrap_or_default()
    }

    /// Brings the list in line with the files. Lines that stay the same are left alone, so that
    /// the scroll position and the focus stay where they are.
    fn refresh(&self) {
        let mut rows = Vec::new();
        let truncated = {
            let files = self.files.borrow();
            let entries = files.as_ref().map_or(&[][..], |files| &files.entries);
            collect(
                entries,
                0,
                &self.open.borrow(),
                self.show_build_files.get(),
                &mut rows,
            );
            files.as_ref().is_some_and(|files| files.truncated)
        };
        let selected = self.selected().map(|row| row.entry.path);
        let old = self.rows();
        let start = old.iter().zip(&rows).take_while(|(a, b)| a == b).count();
        let end = old[start..]
            .iter()
            .rev()
            .zip(rows[start..].iter().rev())
            .take_while(|(a, b)| a == b)
            .count();
        let added: Vec<_> = rows[start..rows.len() - end]
            .iter()
            .map(|row| glib::BoxedAnyObject::new(row.clone()))
            .collect();
        let number = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
        let removed = old.len() - end - start;
        if removed > 0 || !added.is_empty() {
            self.model.splice(number(start), number(removed), &added);
        }
        for (path, widget) in &*self.shown.borrow() {
            widget.show_open(self.open.borrow().contains(path));
        }
        let select = self.wanted.borrow().clone().or(selected);
        let index = select.and_then(|path| self.index_of(&path));
        if let Some(index) = index
            && self.selection.selected() != index
        {
            self.selection.set_selected(index);
        }

        let note = if self.files.borrow().is_none() {
            ""
        } else if truncated {
            "This folder is very large, so only part of it is listed."
        } else if rows.is_empty() {
            "This folder is empty. Create a .tex file to start."
        } else {
            ""
        };
        self.note.set_label(note);
        self.note.set_visible(!note.is_empty());
    }

    /// Where a line is, for placing a popover next to it.
    fn place_of(&self, path: &str) -> gdk::Rectangle {
        let shown = self.shown.borrow();
        let bounds = shown
            .get(path)
            .and_then(|widget| widget.line.compute_bounds(&self.root));
        let whole = |n: f32| {
            #[allow(clippy::cast_possible_truncation, reason = "positions on the screen")]
            let n = n as i32;
            n
        };
        match bounds {
            Some(b) => gdk::Rectangle::new(
                whole(b.x()),
                whole(b.y()),
                whole(b.width()).min(120),
                whole(b.height()),
            ),
            None => gdk::Rectangle::new(0, 0, self.root.width(), 34),
        }
    }
}

/// The folder an entry stands for: itself, or the one it is in.
fn folder_of(entry: &Entry) -> String {
    match entry.kind {
        EntryKind::Folder => entry.path.clone(),
        _ => parent_of(&entry.path).to_owned(),
    }
}

fn collect(
    entries: &[Entry],
    depth: i32,
    open: &HashSet<String>,
    build_files: bool,
    rows: &mut Vec<Row>,
) {
    for entry in entries
        .iter()
        .filter(|entry| build_files || !entry.is_build)
    {
        rows.push(Row {
            entry: Entry {
                name: entry.name.clone(),
                path: entry.path.clone(),
                children: Vec::new(),
                ..*entry
            },
            depth,
        });
        if entry.kind == EntryKind::Folder && open.contains(&entry.path) {
            collect(&entry.children, depth + 1, open, build_files, rows);
        }
    }
}

impl RowWidget {
    fn new() -> Self {
        let widget = Self {
            guides: gtk::Box::new(gtk::Orientation::Horizontal, 0),
            icon: gtk::Image::new(),
            is_folder: Cell::new(false),
            name: gtk::Label::builder()
                .xalign(0.0)
                .ellipsize(pango::EllipsizeMode::Middle)
                .build(),
            line: gtk::Box::new(gtk::Orientation::Horizontal, 6),
        };
        widget.line.append(&widget.guides);
        widget.line.append(&widget.icon);
        widget.line.append(&widget.name);
        widget
    }

    fn show(&self, row: &Row) {
        let Row { entry, depth } = row;
        while let Some(guide) = self.guides.first_child() {
            self.guides.remove(&guide);
        }
        for _ in 0..*depth {
            let guide = gtk::Box::builder().width_request(INDENT).build();
            guide.add_css_class("guide");
            self.guides.append(&guide);
        }
        self.guides.set_visible(*depth > 0);
        self.is_folder.set(entry.kind == EntryKind::Folder);
        self.icon.set_icon_name(match entry.kind {
            // Depends on whether it is open.
            EntryKind::Folder => None,
            EntryKind::Blocked => Some("action-unavailable-symbolic"),
            EntryKind::File => Some(file_icon(&entry.path)),
        });
        self.name.set_label(&entry.name);
        let blocked = format!(
            "{} can't be opened. It is a link that leaves the project or is broken, or it is not \
             readable.",
            entry.name
        );
        let tooltip = match entry.kind {
            EntryKind::Blocked => &blocked,
            _ => &entry.name,
        };
        self.line.set_tooltip_text(Some(tooltip));
        let dim = entry.is_build || entry.kind == EntryKind::Blocked;
        self.line
            .set_css_classes(if dim { &["dim-label"] } else { &[] });
    }

    fn show_open(&self, open: bool) {
        if !self.is_folder.get() {
            return;
        }
        let icon = if open {
            "pan-down-symbolic"
        } else {
            "pan-end-symbolic"
        };
        self.icon.set_icon_name(Some(icon));
    }
}

impl App {
    /// Brings the list in line with the files and the settings.
    pub fn show_tree(&self) {
        let on = self.settings.borrow().show_build_files;
        let tree = &self.tree;
        tree.show_build_files.set(on);
        let before = self.flags.updating.replace(true);
        tree.build_files.set_active(on);
        self.flags.updating.set(before);
        let icon = if on {
            "view-reveal-symbolic"
        } else {
            "view-conceal-symbolic"
        };
        tree.build_files.set_icon_name(icon);
        let verb = if on { "Hide" } else { "Show" };
        let tooltip = format!("{verb} LaTeX build files");
        tree.build_files.set_tooltip_text(Some(&tooltip));
        tree.refresh();
    }

    pub fn connect_tree(self: &Rc<Self>) {
        let tree = &self.tree;
        let title = gtk::Label::builder()
            .label("Explorer")
            .xalign(0.0)
            .hexpand(true)
            .build();
        title.add_css_class("panel-title");
        tree.build_files.add_css_class("flat");
        name_for_screen_readers(&tree.build_files, "Show LaTeX build files");
        let bar = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        bar.add_css_class("panel-bar");
        bar.append(&title);
        bar.append(&tree.new_file);
        bar.append(&tree.new_folder);
        bar.append(&tree.build_files);
        let scroller = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .child(&tree.list)
            .build();
        tree.root.append(&bar);
        tree.root.append(&tree.note);
        tree.root.append(&scroller);
        tree.root.set_size_request(180, -1);
        tree.root.add_css_class("file-tree");
        tree.menu.set_parent(&tree.root);
        tree.naming.set_parent(&tree.root);

        tree.new_file.connect_clicked({
            let app = self.clone();
            move |_| app.ask_name(Naming::File(app.tree.target()))
        });
        tree.new_folder.connect_clicked({
            let app = self.clone();
            move |_| app.ask_name(Naming::Folder(app.tree.target()))
        });
        tree.build_files.connect_toggled({
            let app = self.clone();
            move |button| {
                let on = button.is_active();
                if !app.flags.updating.get() {
                    app.change_settings(|settings| settings.show_build_files = on);
                }
            }
        });
        tree.list.set_factory(Some(&self.tree_factory()));

        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        keys.connect_key_pressed({
            let app = self.clone();
            move |_, key, _, modifiers| {
                let control = gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::ALT_MASK;
                if !modifiers.intersects(control) && app.on_tree_key(key) {
                    glib::Propagation::Stop
                } else {
                    glib::Propagation::Proceed
                }
            }
        });
        tree.list.add_controller(keys);

        // The empty space below the files.
        let click = gtk::GestureClick::builder()
            .button(gdk::BUTTON_SECONDARY)
            .build();
        click.connect_pressed({
            let app = self.clone();
            move |_, _, x, y| app.open_tree_menu(None, x, y)
        });
        scroller.add_controller(click);
    }

    fn tree_factory(self: &Rc<Self>) -> gtk::SignalListItemFactory {
        let factory = gtk::SignalListItemFactory::new();
        let widgets: Rc<RefCell<HashMap<gtk::ListItem, Rc<RowWidget>>>> = Rc::default();
        factory.connect_setup({
            let (app, widgets) = (Rc::downgrade(self), widgets.clone());
            move |_, item| {
                let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
                    return;
                };
                let widget = Rc::new(RowWidget::new());
                item.set_child(Some(&widget.line));
                let click = |button: u32, react: fn(&Rc<Self>, &gtk::ListItem, f64, f64)| {
                    let click = gtk::GestureClick::builder().button(button).build();
                    let (app, item) = (app.clone(), item.downgrade());
                    click.connect_released(move |_, _, x, y| {
                        if let (Some(app), Some(item)) = (app.upgrade(), item.upgrade()) {
                            react(&app, &item, x, y);
                        }
                    });
                    click
                };
                widget
                    .line
                    .add_controller(click(gdk::BUTTON_PRIMARY, |app, item, _, _| {
                        if let Some(row) = app.tree.row(item.position()) {
                            app.tree.selection.set_selected(item.position());
                            app.open_row(&row);
                        }
                    }));
                let menu = click(gdk::BUTTON_SECONDARY, |app, item, x, y| {
                    let row = app.tree.row(item.position());
                    let line = item.child();
                    if let (Some(row), Some(line)) = (row, line) {
                        app.tree.selection.set_selected(item.position());
                        let at = line.translate_coordinates(&app.tree.root, x, y);
                        let (x, y) = at.unwrap_or((x, y));
                        app.open_tree_menu(Some(row.entry), x, y);
                    }
                });
                // The click is dealt with here, and not by the list's own menu as well.
                menu.connect_pressed(|gesture, _, _, _| {
                    gesture.set_state(gtk::EventSequenceState::Claimed);
                });
                widget.line.add_controller(menu);
                widgets.borrow_mut().insert(item.clone(), widget);
            }
        });
        factory.connect_teardown({
            let widgets = widgets.clone();
            move |_, item| {
                if let Some(item) = item.downcast_ref::<gtk::ListItem>() {
                    widgets.borrow_mut().remove(item);
                }
            }
        });
        let row_of = |item: &gtk::ListItem| {
            let item = item.clone();
            let row = item.item().and_downcast::<glib::BoxedAnyObject>()?;
            let row = row.borrow::<Row>().clone();
            Some((item, row))
        };
        factory.connect_bind({
            let (app, widgets) = (Rc::downgrade(self), widgets.clone());
            move |_, item| {
                if let (Some(app), Some((item, row))) = (app.upgrade(), row_of(item))
                    && let Some(widget) = widgets.borrow().get(&item)
                {
                    widget.show(&row);
                    widget.show_open(app.tree.open.borrow().contains(&row.entry.path));
                    let mut shown = app.tree.shown.borrow_mut();
                    shown.insert(row.entry.path, widget.clone());
                }
            }
        });
        factory.connect_unbind({
            let shown = self.tree.shown.clone();
            move |_, item| {
                if let Some((item, row)) = row_of(item) {
                    let mut shown = shown.borrow_mut();
                    let same = |widget: &Rc<RowWidget>| {
                        widgets
                            .borrow()
                            .get(&item)
                            .is_some_and(|own| Rc::ptr_eq(own, widget))
                    };
                    if shown.get(&row.entry.path).is_some_and(same) {
                        shown.remove(&row.entry.path);
                    }
                }
            }
        });
        factory
    }

    fn open_row(self: &Rc<Self>, row: &Row) {
        let path = row.entry.path.clone();
        match row.entry.kind {
            EntryKind::Folder => {
                let open = self.tree.open.borrow().contains(&path);
                self.tree.wanted.take();
                self.tree.set_open(&path, !open);
            }
            EntryKind::File => self.spawn(async move |app| {
                app.open_file(&path).await;
            }),
            EntryKind::Blocked => {}
        }
    }

    fn on_tree_key(self: &Rc<Self>, key: gdk::Key) -> bool {
        let tree = &self.tree;
        let Some(row) = tree.selected() else {
            return false;
        };
        let path = row.entry.path.clone();
        let is_folder = row.entry.kind == EntryKind::Folder;
        let is_open = is_folder && tree.open.borrow().contains(&path);
        let go_to = |index: Option<u32>| {
            if let Some(index) = index.filter(|index| *index < tree.model.n_items()) {
                tree.wanted.take();
                tree.selection.set_selected(index);
                let _ = tree
                    .list
                    .activate_action("list.scroll-to-item", Some(&index.to_variant()));
                self.focus_row(index);
            }
        };
        match key {
            gdk::Key::Down | gdk::Key::KP_Down => go_to(Some(tree.selection.selected() + 1)),
            gdk::Key::Up | gdk::Key::KP_Up => go_to(tree.selection.selected().checked_sub(1)),
            gdk::Key::Home => go_to(Some(0)),
            gdk::Key::End => go_to(tree.model.n_items().checked_sub(1)),
            gdk::Key::Right | gdk::Key::KP_Right if is_open => {
                // The first file in it, if it has any.
                let next = tree.selection.selected() + 1;
                if tree.row(next).is_some_and(|next| next.depth > row.depth) {
                    go_to(Some(next));
                }
            }
            gdk::Key::Right | gdk::Key::KP_Right if is_folder => tree.set_open(&path, true),
            gdk::Key::Left | gdk::Key::KP_Left if is_open => tree.set_open(&path, false),
            gdk::Key::Left | gdk::Key::KP_Left => go_to(tree.index_of(parent_of(&path))),
            gdk::Key::Return | gdk::Key::KP_Enter | gdk::Key::space => self.open_row(&row),
            gdk::Key::F2 => self.ask_name(Naming::Rename(row.entry)),
            gdk::Key::Delete | gdk::Key::KP_Delete => {
                self.spawn(async move |app| app.trash_entry(row.entry).await);
            }
            gdk::Key::Menu => {
                let place = tree.place_of(&path);
                let (x, y) = (place.x() + 20, place.y() + place.height());
                self.open_tree_menu(Some(row.entry), f64::from(x), f64::from(y));
            }
            _ => return false,
        }
        true
    }

    /// Moves the keyboard focus to a line that is on screen.
    fn focus_row(&self, index: u32) {
        let path = self.tree.row(index).map(|row| row.entry.path);
        let shown = self.tree.shown.borrow();
        let line = path.and_then(|path| shown.get(&path).map(|w| w.line.clone()));
        drop(shown);
        if let Some(line) = line.and_then(|line| line.parent()) {
            line.grab_focus();
        }
    }

    /// Opens the menu at a place in the panel, or in the empty space below the files.
    fn open_tree_menu(self: &Rc<Self>, entry: Option<Entry>, x: f64, y: f64) {
        #[allow(clippy::cast_possible_truncation, reason = "a position on the screen")]
        let (x, mut y) = (x as i32, y as i32);
        if entry.is_none() {
            // This was measured from below the panel's bar.
            y += self.tree.root.height() - self.tree.list.parent().map_or(0, |p| p.height());
        }
        let parent = entry.as_ref().map(folder_of).unwrap_or_default();
        let menu = Menu::new(&self.tree.menu);
        let naming = |label: &str, shortcut: &str, naming: Naming| {
            let app = self.clone();
            menu.item(label, shortcut, move || app.ask_name(naming.clone()));
        };
        naming("New file", "", Naming::File(parent.clone()));
        naming("New folder", "", Naming::Folder(parent));
        if let Some(entry) = entry {
            naming("Rename", "F2", Naming::Rename(entry.clone()));
            let app = self.clone();
            menu.item("Move to trash", "Delete", move || {
                let entry = entry.clone();
                app.spawn(async move |app| app.trash_entry(entry).await);
            });
        }
        let place = gdk::Rectangle::new(x, y, 1, 1);
        self.tree.menu.set_pointing_to(Some(&place));
        self.tree.menu.popup();
    }

    /// Asks for the name of a new or existing file, next to where it is or will be.
    fn ask_name(self: &Rc<Self>, naming: Naming) {
        let (title, name, hint, button, near) = match &naming {
            Naming::File(parent) => ("Name of the new file", "", "name.tex", "Create", parent),
            Naming::Folder(parent) => (
                "Name of the new folder",
                "",
                "Folder name",
                "Create",
                parent,
            ),
            Naming::Rename(entry) => ("New name", entry.name.as_str(), "", "Rename", &entry.path),
        };
        let label = match &naming {
            Naming::Rename(_) => title.to_owned(),
            _ if near.is_empty() => title.to_owned(),
            _ => format!("{title} in {}", base_name(near)),
        };
        let entry = gtk::Entry::builder()
            .text(name)
            .placeholder_text(hint)
            .build();
        entry.set_width_chars(26);
        entry.set_hexpand(true);
        name_for_screen_readers(&entry, title);
        let confirm = gtk::Button::with_label(button);
        confirm.add_css_class("suggested-action");
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        row.append(&entry);
        row.append(&confirm);
        let error = gtk::Label::builder()
            .wrap(true)
            .max_width_chars(36)
            .xalign(0.0)
            .visible(false)
            .build();
        error.add_css_class("error");
        let column = gtk::Box::new(gtk::Orientation::Vertical, 6);
        column.append(&super::ask::text(&label));
        column.append(&row);
        column.append(&error);

        entry.connect_changed({
            let error = error.clone();
            move |_| error.set_visible(false)
        });
        entry.connect_activate({
            let confirm = confirm.clone();
            move |_| {
                confirm.emit_clicked();
            }
        });
        confirm.connect_clicked({
            let (app, naming, entry) = (self.clone(), naming.clone(), entry.downgrade());
            move |button| {
                let Some(name) = entry.upgrade().map(|entry| entry.text().to_string()) else {
                    return;
                };
                let (naming, error, button) = (naming.clone(), error.clone(), button.clone());
                button.set_sensitive(false);
                app.spawn(async move |app| {
                    let result = match naming {
                        Naming::File(parent) => app.create_entry(parent, name, false).await,
                        Naming::Folder(parent) => app.create_entry(parent, name, true).await,
                        Naming::Rename(entry) => app.rename_entry(entry.path, name).await,
                    };
                    button.set_sensitive(true);
                    match result {
                        Ok(()) => app.tree.naming.popdown(),
                        Err(problem) => {
                            error.set_label(&problem.to_string());
                            error.set_visible(true);
                        }
                    }
                });
            }
        });
        let popover = &self.tree.naming;
        popover.set_child(Some(&column));
        popover.set_pointing_to(Some(&self.tree.place_of(near)));
        popover.popup();
        entry.grab_focus();
        // Select the name without its extension, since that is the part people usually change.
        let dot = name.rfind('.').filter(|dot| *dot > 0);
        let end = name[..dot.unwrap_or(name.len())].chars().count();
        entry.select_region(0, i32::try_from(end).unwrap_or(-1));
    }
}
