//! Follows places in a text while it is edited. The compiler and the PDF speak of lines as they
//! were when the project was compiled. Positions are counted in characters.

use std::rc::Rc;

#[derive(Debug, Clone, Copy)]
struct Edit {
    at: usize,
    removed: usize,
    inserted: usize,
}

/// Which side of text inserted right at a position the position ends up on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Before,
    After,
}

/// A text as it was at some moment.
#[derive(Debug, Clone)]
pub struct Snapshot {
    pub text: Rc<str>,
    /// How many edits had been made by then.
    since: usize,
}

/// The edits made to a text, in order.
#[derive(Debug, Default)]
pub struct Edits {
    list: Vec<Edit>,
    /// How many edits were forgotten because no snapshot needs them.
    forgotten: usize,
    /// Edits before this one belong to a snapshot and may not grow.
    fixed: usize,
}

impl Edits {
    pub fn snapshot(&mut self, text: Rc<str>) -> Snapshot {
        self.fixed = self.forgotten + self.list.len();
        Snapshot {
            text,
            since: self.fixed,
        }
    }

    pub fn inserted(&mut self, at: usize, length: usize) {
        if self.may_grow()
            && let Some(last) = self.list.last_mut()
            && last.at + last.inserted == at
        {
            last.inserted += length;
        } else {
            self.push(at, 0, length);
        }
    }

    pub fn removed(&mut self, at: usize, length: usize) {
        self.push(at, length, 0);
    }

    fn may_grow(&self) -> bool {
        self.forgotten + self.list.len() > self.fixed
    }

    fn push(&mut self, at: usize, removed: usize, inserted: usize) {
        self.list.push(Edit {
            at,
            removed,
            inserted,
        });
    }

    /// Drops the edits that came before all of the snapshots still in use.
    pub fn forget_before<'a>(&mut self, in_use: impl Iterator<Item = &'a Snapshot>) {
        let oldest = in_use
            .map(|s| s.since)
            .min()
            .unwrap_or(self.forgotten + self.list.len());
        self.list.drain(..oldest.saturating_sub(self.forgotten));
        self.forgotten = self.forgotten.max(oldest);
    }

    fn since(&self, snapshot: &Snapshot) -> &[Edit] {
        self.list
            .get(snapshot.since.saturating_sub(self.forgotten)..)
            .unwrap_or_default()
    }

    /// Where a place in the snapshot is now.
    pub fn now(&self, snapshot: &Snapshot, position: usize, side: Side) -> usize {
        self.since(snapshot).iter().fold(position, |at, edit| {
            follow(at, side, edit.at, edit.removed, edit.inserted)
        })
    }

    /// Where a place in the current text was in the snapshot.
    pub fn then(&self, snapshot: &Snapshot, position: usize) -> usize {
        self.since(snapshot).iter().rev().fold(position, |at, e| {
            follow(at, Side::Before, e.at, e.inserted, e.removed)
        })
    }
}

fn follow(position: usize, side: Side, at: usize, removed: usize, inserted: usize) -> usize {
    if position < at || (position == at && removed > 0) {
        position
    } else if position > at + removed || (removed > 0 && position == at + removed) {
        position - removed + inserted
    } else if side == Side::After {
        at + inserted
    } else {
        at
    }
}

/// The start of a line, counted from 1. Lines that don't exist count as the nearest one.
pub fn line_start(text: &str, line: u32) -> usize {
    let wanted = line.max(1) as usize - 1;
    let mut start = 0;
    let mut lines = text.split('\n').peekable();
    for _ in 0..wanted {
        let Some(line) = lines.next() else { break };
        if lines.peek().is_none() {
            break;
        }
        start += line.chars().count() + 1;
    }
    start
}

/// The line that a position is in, counted from 1.
pub fn line_at(text: &str, position: usize) -> u32 {
    let before = text.chars().take(position).filter(|c| *c == '\n').count();
    u32::try_from(before + 1).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follows_places_forwards_and_back() {
        let mut edits = Edits::default();
        let text: Rc<str> = "one\ntwo\nthree".into();
        let start = edits.snapshot(text.clone());
        // Typing "a\n" one key at a time in front, then deleting "two\n".
        edits.inserted(0, 1);
        edits.inserted(1, 1);
        edits.removed(6, 4);
        assert_eq!(edits.list.len(), 2);
        assert_eq!(edits.now(&start, line_start(&text, 1), Side::After), 2);
        assert_eq!(edits.now(&start, line_start(&text, 3), Side::After), 6);
        assert_eq!(edits.now(&start, 5, Side::After), 6);
        assert_eq!(line_at(&text, edits.then(&start, 6)), 2);
        assert_eq!(line_at(&text, edits.then(&start, 7)), 3);
        assert_eq!(edits.then(&start, 0), 0);
    }

    #[test]
    fn snapshots_are_independent_and_old_edits_are_forgotten() {
        let mut edits = Edits::default();
        let first = edits.snapshot("ab".into());
        edits.inserted(0, 3);
        let second = edits.snapshot("xxxab".into());
        edits.inserted(3, 1);
        assert_eq!(edits.now(&first, 1, Side::Before), 5);
        assert_eq!(edits.now(&second, 4, Side::Before), 5);
        edits.forget_before([&second].into_iter());
        assert_eq!(edits.list.len(), 1);
        assert_eq!(edits.now(&second, 4, Side::Before), 5);
    }

    #[test]
    fn lines_that_do_not_exist_count_as_the_nearest() {
        assert_eq!(line_start("a\nbc", 0), 0);
        assert_eq!(line_start("a\nbc", 2), 2);
        assert_eq!(line_start("a\nbc", 9), 2);
        assert_eq!(line_start("", 5), 0);
    }
}
