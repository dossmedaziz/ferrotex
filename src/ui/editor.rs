//! The source editor: how it looks, how it reacts to keys, and the marks next to the lines.

use std::ops::Range;
use std::path::Path;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, gio, glib, pango};
use sourceview5::prelude::*;

use super::App;
use super::documents::{Text, TextTab};
use crate::colours;
use crate::latex::complete::close_on_enter;
use crate::paths::extension;
use crate::problems::{Problem, Severity};

pub const INDENT: &str = "  ";
const ERROR: &str = "error";
const WARNING: &str = "warning";
// The gutter only shows symbolic icons in grey, so these bring their own colours.
const ERROR_ICON: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16">
<circle cx="8" cy="8" r="6.5" fill="#e01b24"/>
<path d="M5.5 5.5l5 5m0-5l-5 5" stroke="#fff" stroke-width="1.8" stroke-linecap="round"/></svg>"##;
const WARNING_ICON: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16">
<path d="M8 2.5L14 13H2z" fill="#e5a50a" stroke="#e5a50a" stroke-width="2" stroke-linejoin="round"/>
<path d="M8 6v3.4m0 2.3v.1" stroke="#fff" stroke-width="1.8" stroke-linecap="round"/></svg>"##;
const LATEX_FILES: [&str; 10] = [
    "tex", "ltx", "sty", "cls", "tikz", "pgf", "dtx", "def", "bbx", "cbx",
];
const PAIRS: [(char, char); 3] = [('{', '}'), ('[', ']'), ('(', ')')];

pub fn is_latex(path: &str) -> bool {
    LATEX_FILES.contains(&extension(path).as_str())
}

/// A character position as GTK counts them.
fn offset(position: usize) -> i32 {
    i32::try_from(position).unwrap_or(i32::MAX)
}

fn iter_at(buffer: &impl IsA<gtk::TextBuffer>, position: usize) -> gtk::TextIter {
    buffer.iter_at_offset(offset(position))
}

pub fn create(path: &str, content: &str) -> (sourceview5::Buffer, sourceview5::View) {
    let buffer = sourceview5::Buffer::new(None);
    buffer.set_implicit_trailing_newline(false);
    buffer.set_highlight_matching_brackets(true);
    let languages = sourceview5::LanguageManager::default();
    let language = if is_latex(path) {
        languages.language("latex")
    } else {
        languages.guess_language(Some(path), None)
    };
    buffer.set_language(language.as_ref());
    // Opening a file isn't something to undo.
    buffer.begin_irreversible_action();
    buffer.set_text(content);
    buffer.end_irreversible_action();
    buffer.place_cursor(&buffer.start_iter());
    follow_theme(&buffer);
    for (name, colour) in [(ERROR, "#e01b24"), (WARNING, "#e5a50a")] {
        let tag = gtk::TextTag::builder()
            .name(name)
            .underline(pango::Underline::Error)
            .build();
        tag.set_underline_rgba(gdk::RGBA::parse(colour).ok().as_ref());
        buffer.tag_table().add(&tag);
    }

    let view = sourceview5::View::with_buffer(&buffer);
    view.add_css_class("code");
    view.set_monospace(true);
    view.set_show_line_numbers(true);
    view.set_show_line_marks(true);
    view.set_highlight_current_line(true);
    view.set_auto_indent(true);
    view.set_insert_spaces_instead_of_tabs(true);
    view.set_tab_width(u32::try_from(INDENT.len()).unwrap_or(2));
    view.set_smart_backspace(true);
    view.set_smart_home_end(sourceview5::SmartHomeEndType::Before);
    view.set_left_margin(6);
    view.set_right_margin(6);
    view.set_top_margin(6);
    view.set_bottom_margin(120);
    view.set_hexpand(true);
    view.set_vexpand(true);
    super::name_for_screen_readers(&view, &format!("Editor: {path}"));
    (buffer, view)
}

/// A text with its search bar.
pub fn layout(text: &Text) -> gtk::Box {
    let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
    column.append(&text.find.root);
    column.append(&gtk::ScrolledWindow::builder().child(&text.view).build());
    column
}

/// Makes the app's own colours for source text known, which are in this folder.
pub fn add_schemes(folder: &Path) {
    let schemes = sourceview5::StyleSchemeManager::default();
    schemes.append_search_path(&folder.to_string_lossy());
}

pub fn follow_theme(buffer: &sourceview5::Buffer) {
    let dark = adw::StyleManager::default().is_dark();
    let (name, usual) = if dark {
        (colours::DARK, "Adwaita-dark")
    } else {
        (colours::LIGHT, "Adwaita")
    };
    let schemes = sourceview5::StyleSchemeManager::default();
    let scheme = schemes.scheme(name).or_else(|| schemes.scheme(usual));
    buffer.set_style_scheme(scheme.as_ref());
}

pub fn set_wrap(view: &sourceview5::View, wrap: bool) {
    view.set_wrap_mode(if wrap {
        gtk::WrapMode::WordChar
    } else {
        gtk::WrapMode::None
    });
}

/// Replaces part of the text, as one step that can be undone.
pub fn replace(buffer: &sourceview5::Buffer, range: Range<usize>, text: &str) {
    buffer.begin_user_action();
    let (mut from, mut to) = (iter_at(buffer, range.start), iter_at(buffer, range.end));
    buffer.delete(&mut from, &mut to);
    buffer.insert(&mut from, text);
    buffer.end_user_action();
}

/// Selects a range and shows it in the middle of the editor.
pub fn select(view: &sourceview5::View, range: Range<usize>) {
    let buffer = view.buffer();
    let (from, to) = (iter_at(&buffer, range.start), iter_at(&buffer, range.end));
    buffer.select_range(&to, &from);
    view.grab_focus();
    let scroll = |view: &sourceview5::View| {
        view.scroll_to_mark(&view.buffer().get_insert(), 0.0, true, 0.0, 0.4);
    };
    scroll(view);
    // A tab that was only just opened doesn't know its size yet.
    let view = view.downgrade();
    glib::idle_add_local_once(move || {
        if let Some(view) = view.upgrade() {
            scroll(&view);
        }
    });
}

// ---------------------------------------------------------------- marks

pub fn clear_marks(text: &Text) {
    let (start, end) = text.buffer.bounds();
    for kind in [ERROR, WARNING] {
        text.buffer.remove_source_marks(&start, &end, Some(kind));
        text.buffer.remove_tag_by_name(kind, &start, &end);
    }
    text.messages.borrow_mut().clear();
}

/// Marks the line that a position is in. The space around its text stays unmarked.
pub fn mark_line(text: &Text, position: usize, problem: &Problem) {
    let kind = match problem.severity {
        Severity::Error => ERROR,
        Severity::Warning | Severity::Layout => WARNING,
    };
    let mut start = iter_at(&text.buffer, position);
    start.set_line_offset(0);
    let mut messages = text.messages.borrow_mut();
    let name = format!("problem-{}", messages.len());
    text.buffer.create_source_mark(Some(&name), kind, &start);
    messages.insert(name, problem.message.clone());

    let mut end = start;
    if !end.ends_line() {
        end.forward_to_line_end();
    }
    while start < end && start.char().is_whitespace() {
        start.forward_char();
    }
    text.buffer.apply_tag_by_name(kind, &start, &end);
}

/// What the marks on a line say, one below the other.
fn messages_at(text: &Text, line: i32) -> Option<String> {
    let messages = text.messages.borrow();
    let mut found = Vec::new();
    for kind in [ERROR, WARNING] {
        for mark in text.buffer.source_marks_at_line(line, Some(kind)) {
            if let Some(message) = mark.name().and_then(|name| messages.get(name.as_str()))
                && !found.contains(message)
            {
                found.push(message.clone());
            }
        }
    }
    (!found.is_empty()).then(|| found.join("\n"))
}

// ---------------------------------------------------------------- behaviour

pub fn connect(app: &Rc<App>, doc: &TextTab) {
    let view = &doc.view;
    let weak = Rc::downgrade(&doc.0);

    for (kind, icon, priority) in [(ERROR, ERROR_ICON, 2), (WARNING, WARNING_ICON, 1)] {
        let look = sourceview5::MarkAttributes::new();
        look.set_gicon(&gio::BytesIcon::new(&glib::Bytes::from_static(
            icon.as_bytes(),
        )));
        look.connect_query_tooltip_text({
            let weak = weak.clone();
            move |_, mark| {
                let tab = weak.upgrade();
                let text = tab.as_ref().and_then(|tab| tab.text());
                text.and_then(|text| messages_at(text, text.buffer.iter_at_mark(mark).line()))
                    .unwrap_or_default()
            }
        });
        view.set_mark_attributes(kind, &look, priority);
    }
    view.set_has_tooltip(true);
    view.connect_query_tooltip({
        let weak = weak.clone();
        move |view, x, y, keyboard, tooltip| {
            let tab = weak.upgrade();
            let Some(text) = tab.as_ref().and_then(|tab| tab.text()) else {
                return false;
            };
            let place = if keyboard {
                Some(text.buffer.iter_at_mark(&text.buffer.get_insert()))
            } else {
                let (x, y) = view.window_to_buffer_coords(gtk::TextWindowType::Widget, x, y);
                view.iter_at_location(x, y)
            };
            // Only on the marked text itself, not on the empty space next to it.
            let marked = |place: &gtk::TextIter| {
                let tags = place.tags();
                let names: Vec<_> = tags.iter().filter_map(TextTagExt::name).collect();
                names.iter().any(|name| name == ERROR || name == WARNING)
            };
            let message = place
                .filter(marked)
                .and_then(|place| messages_at(text, place.line()));
            tooltip.set_text(message.as_deref());
            message.is_some()
        }
    });

    // Before the editor's own keys.
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    keys.connect_key_pressed({
        let (app, weak) = (app.clone(), weak.clone());
        move |_, key, _, modifiers| {
            let tab = weak.upgrade();
            let Some(text) = tab.as_ref().and_then(|tab| tab.text()) else {
                return glib::Propagation::Proceed;
            };
            if on_key(&app, text, key, modifiers) {
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        }
    });
    view.add_controller(keys);
    let leave = gtk::EventControllerFocus::new();
    leave.connect_leave({
        let weak = weak.clone();
        move |_| {
            if let Some(tab) = weak.upgrade()
                && let Some(text) = tab.text()
            {
                text.popup.close();
            }
        }
    });
    view.add_controller(leave);

    doc.buffer.connect_insert_text({
        let weak = weak.clone();
        move |buffer, at, inserted| {
            // Only what is typed asks for suggestions, not what is pasted or loaded.
            let mut chars = inserted.chars();
            let typed =
                matches!((chars.next(), chars.next()), (Some(c), None) if !c.is_whitespace());
            if typed
                && at.offset() == buffer.cursor_position()
                && let Some(tab) = weak.upgrade()
                && let Some(text) = tab.text()
            {
                text.popup.typed();
            }
        }
    });
    doc.popup.connect(app, doc);
}

/// Handles a key before the editor does. Gives true when that is all there is to do.
fn on_key(app: &Rc<App>, text: &Text, key: gdk::Key, modifiers: gdk::ModifierType) -> bool {
    let control = modifiers.contains(gdk::ModifierType::CONTROL_MASK);
    let alt = modifiers.contains(gdk::ModifierType::ALT_MASK);
    let shift = modifiers.contains(gdk::ModifierType::SHIFT_MASK);
    if control && !alt {
        return match key {
            gdk::Key::space => {
                text.popup.ask(app);
                true
            }
            gdk::Key::slash => {
                toggle_comment(&text.buffer);
                true
            }
            _ => false,
        };
    }
    if alt || !text.view.is_editable() {
        return false;
    }
    if text.popup.on_key(app, text, key, shift) {
        return true;
    }
    if matches!(key, gdk::Key::Tab | gdk::Key::ISO_Left_Tab) {
        return text.fields.step(&text.buffer, shift);
    }
    if key == gdk::Key::Escape {
        text.fields.forget(&text.buffer);
        return false;
    }
    if matches!(key, gdk::Key::Return | gdk::Key::KP_Enter) && !shift {
        return text.popup.is_latex() && close_environment(text);
    }
    if key == gdk::Key::BackSpace && !shift {
        return delete_pair(&text.buffer);
    }
    key.to_unicode()
        .is_some_and(|typed| type_bracket(&text.buffer, typed))
}

/// The text before the cursor, provided nothing is selected.
fn before_cursor(buffer: &sourceview5::Buffer) -> Option<(gtk::TextIter, String)> {
    if buffer.has_selection() {
        return None;
    }
    let cursor = buffer.iter_at_mark(&buffer.get_insert());
    let before = buffer.text(&buffer.start_iter(), &cursor, true);
    Some((cursor, before.into()))
}

/// On Enter after `\begin{name}`: adds the matching `\end{name}` if it is missing.
fn close_environment(text: &Text) -> bool {
    let buffer = &text.buffer;
    let Some((cursor, before)) = before_cursor(buffer) else {
        return false;
    };
    // Most lines have nothing to close, so look at the line before reading the whole text.
    let line = before.rsplit('\n').next().unwrap_or_default();
    if !line.contains("\\begin{") {
        return false;
    }
    let Some((first, second)) = close_on_enter(&text.content(), before.len(), INDENT) else {
        return false;
    };
    let mut rest = cursor;
    if !rest.ends_line() {
        rest.forward_to_line_end();
    }
    let at = usize::try_from(cursor.offset()).unwrap_or(0);
    let end = usize::try_from(rest.offset()).unwrap_or(at);
    replace(buffer, at..end, &format!("{first}{second}"));
    buffer.place_cursor(&iter_at(buffer, at + first.chars().count()));
    text.view.scroll_mark_onscreen(&buffer.get_insert());
    true
}

/// Closes brackets as they are typed, and steps over the closing ones.
fn type_bracket(buffer: &sourceview5::Buffer, typed: char) -> bool {
    if let Some((open, close)) = PAIRS.iter().find(|(open, _)| *open == typed) {
        if let Some((from, to)) = buffer.selection_bounds() {
            // Puts the brackets around the selection, and keeps it.
            let (start, end) = (from.offset(), to.offset());
            let selected = buffer.text(&from, &to, true);
            let range = usize::try_from(start).unwrap_or(0)..usize::try_from(end).unwrap_or(0);
            replace(buffer, range, &format!("{open}{selected}{close}"));
            let place = |at| buffer.iter_at_offset(at);
            buffer.select_range(&place(end + 1), &place(start + 1));
            return true;
        }
        let cursor = buffer.iter_at_mark(&buffer.get_insert());
        let mut previous = cursor;
        // "\{" and "\[" are commands with an ending of their own.
        let escaped = previous.backward_char() && previous.char() == '\\';
        let next = cursor.char();
        let room = cursor.is_end() || next.is_whitespace() || "}])$,.;:".contains(next);
        if escaped || !room {
            return false;
        }
        let at = usize::try_from(cursor.offset()).unwrap_or(0);
        // The first character goes in by itself, so that it counts as typed.
        buffer.begin_user_action();
        buffer.insert_at_cursor(&open.to_string());
        buffer.insert_at_cursor(&close.to_string());
        buffer.end_user_action();
        buffer.place_cursor(&iter_at(buffer, at + 1));
        return true;
    }
    if let Some((open, close)) = PAIRS.iter().find(|(_, close)| *close == typed) {
        if buffer.has_selection() {
            return false;
        }
        let mut cursor = buffer.iter_at_mark(&buffer.get_insert());
        if cursor.char() != *close || !balanced(buffer, &cursor, *open, *close) {
            return false;
        }
        cursor.forward_char();
        buffer.place_cursor(&cursor);
        return true;
    }
    false
}

/// Whether every bracket on the cursor's line has a partner there.
fn balanced(buffer: &sourceview5::Buffer, at: &gtk::TextIter, open: char, close: char) -> bool {
    let (mut start, mut end) = (*at, *at);
    start.set_line_offset(0);
    if !end.ends_line() {
        end.forward_to_line_end();
    }
    let mut escaped = false;
    let (mut opened, mut closed) = (0, 0);
    for c in buffer.text(&start, &end, true).chars() {
        if !escaped {
            opened += usize::from(c == open);
            closed += usize::from(c == close);
        }
        escaped = c == '\\' && !escaped;
    }
    opened == closed
}

/// Backspace between two brackets that belong together deletes both.
fn delete_pair(buffer: &sourceview5::Buffer) -> bool {
    if buffer.has_selection() {
        return false;
    }
    let mut to = buffer.iter_at_mark(&buffer.get_insert());
    let mut from = to;
    if !from.backward_char() || !PAIRS.contains(&(from.char(), to.char())) {
        return false;
    }
    to.forward_char();
    buffer.begin_user_action();
    buffer.delete(&mut from, &mut to);
    buffer.end_user_action();
    true
}

/// Turns the selected lines into comments, or back if they all are.
fn toggle_comment(buffer: &sourceview5::Buffer) {
    let (from, to) = buffer.selection_bounds().unwrap_or_else(|| {
        let cursor = buffer.iter_at_mark(&buffer.get_insert());
        (cursor, cursor)
    });
    let last = if to > from && to.starts_line() {
        to.line() - 1
    } else {
        to.line()
    };
    let line_text = |line: i32| -> Option<String> {
        let start = buffer.iter_at_line(line)?;
        let mut end = start;
        if !end.ends_line() {
            end.forward_to_line_end();
        }
        Some(buffer.text(&start, &end, true).into())
    };
    let lines: Vec<_> = (from.line()..=last)
        .filter_map(|line| Some((line, line_text(line)?)))
        .filter(|(_, text)| !text.trim().is_empty())
        .collect();
    let indent = |text: &str| text.chars().take_while(|c| c.is_whitespace()).count();
    let commented = lines
        .iter()
        .all(|(_, text)| text.trim_start().starts_with('%'));
    let column = lines.iter().map(|(_, text)| indent(text)).min();
    buffer.begin_user_action();
    for (line, text) in &lines {
        let column = if commented {
            Some(indent(text))
        } else {
            column
        };
        let Some(mut at) = buffer.iter_at_line_offset(*line, offset(column.unwrap_or(0))) else {
            continue;
        };
        if commented {
            let spaced = text.trim_start().starts_with("% ");
            let mut end = at;
            end.forward_chars(1 + i32::from(spaced));
            buffer.delete(&mut at, &mut end);
        } else {
            buffer.insert(&mut at, "% ");
        }
    }
    buffer.end_user_action();
}
