//! The places to fill in after a suggestion was inserted. Tab goes from one to the next.

use std::cell::{Cell, RefCell};

use gtk::prelude::*;

use super::editor::INDENT;
use crate::latex::complete::Piece;

#[derive(Default)]
pub struct Fields {
    marks: RefCell<Vec<(gtk::TextMark, gtk::TextMark)>>,
    current: Cell<usize>,
}

impl Fields {
    /// Inserts the pieces and selects the first field.
    pub fn insert(&self, buffer: &sourceview5::Buffer, at: &gtk::TextIter, pieces: &[Piece]) {
        self.forget(buffer);
        let mut line = *at;
        line.set_line_offset(0);
        let line = buffer.text(&line, at, true);
        let blanks = line.chars().take_while(|c| *c == ' ' || *c == '\t');
        let new_line: String = std::iter::once('\n').chain(blanks).collect();

        let mut text = String::new();
        let mut places = Vec::new();
        for piece in pieces {
            let (Piece::Text(part) | Piece::Field(part)) = piece;
            let start = text.chars().count();
            text.push_str(&part.replace('\n', &new_line).replace('\t', INDENT));
            if matches!(piece, Piece::Field(_)) {
                places.push((start, text.chars().count()));
            }
        }
        let offset = at.offset();
        let mut end = *at;
        buffer.insert(&mut end, &text);
        let place =
            |chars: usize| buffer.iter_at_offset(offset + i32::try_from(chars).unwrap_or(0));
        // What is typed in an empty field goes between its marks.
        let marks = places.iter().map(|(start, end)| {
            let start = buffer.create_mark(None, &place(*start), true);
            (start, buffer.create_mark(None, &place(*end), false))
        });
        self.marks.replace(marks.collect());
        if places.is_empty() {
            buffer.place_cursor(&end);
        } else {
            self.go_to(buffer, 0);
        }
    }

    pub fn forget(&self, buffer: &sourceview5::Buffer) {
        for (start, end) in self.marks.take() {
            buffer.delete_mark(&start);
            buffer.delete_mark(&end);
        }
    }

    fn go_to(&self, buffer: &sourceview5::Buffer, index: usize) {
        let marks = self.marks.borrow().clone();
        if let Some((start, end)) = marks.get(index) {
            buffer.select_range(&buffer.iter_at_mark(end), &buffer.iter_at_mark(start));
            self.current.set(index);
        }
        // The last field is where it ends.
        if index + 1 >= marks.len() {
            self.forget(buffer);
        }
    }

    /// Goes to the next or previous field. Gives false when there is none, or when the cursor has
    /// left the current one.
    pub fn step(&self, buffer: &sourceview5::Buffer, back: bool) -> bool {
        let current = self.current.get();
        let Some((start, end)) = self.marks.borrow().get(current).cloned() else {
            return false;
        };
        let cursor = buffer.cursor_position();
        let inside = buffer.iter_at_mark(&start).offset()..=buffer.iter_at_mark(&end).offset();
        if !inside.contains(&cursor) {
            self.forget(buffer);
            return false;
        }
        let next = if back {
            current.checked_sub(1)
        } else {
            Some(current + 1)
        };
        if let Some(next) = next {
            self.go_to(buffer, next);
        }
        true
    }
}
