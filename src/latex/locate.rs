//! SyncTeX only knows which line a piece of the PDF comes from. The clicked word tells where in
//! the line, which matters when a whole paragraph is written as one line.

use std::ops::Range;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClickedText {
    pub word: String,
    /// What comes before the word in the PDF, to tell repeated words apart.
    pub before: String,
}

/// Equations are recorded a few lines off, so nearby lines count too.
const NEARBY: [isize; 5] = [0, -1, 1, -2, 2];

/// Finds the clicked word on or near a line (counted from 1), or else the start of the line's
/// text. The result counts characters from the start of the text.
pub fn locate(text: &str, line: u32, clicked: Option<&ClickedText>) -> Range<usize> {
    let lines: Vec<&str> = text.split('\n').collect();
    let mut starts = Vec::with_capacity(lines.len());
    let mut at = 0;
    for line in &lines {
        starts.push(at);
        at += line.chars().count() + 1;
    }
    let mut wanted = (line.max(1) as usize - 1).min(lines.len() - 1);
    if let Some(clicked) = clicked {
        let before: Vec<_> = words(&clicked.before).map(|(_, word)| word).collect();
        for number in NEARBY.iter().filter_map(|o| wanted.checked_add_signed(*o)) {
            let Some(line) = lines.get(number) else {
                continue;
            };
            if let Some(column) = best_match(line, &clicked.word, &before) {
                let from = starts[number] + column;
                return from..from + clicked.word.chars().count();
            }
        }
    }
    // TeX finishes a paragraph at the empty line after it, and may name that one.
    while wanted > 0 && lines[wanted].trim().is_empty() {
        wanted -= 1;
    }
    let indent = lines[wanted]
        .chars()
        .take_while(|c| c.is_whitespace())
        .count();
    let start = starts[wanted] + indent;
    start..start
}

/// The column of the word with the most of the same words before it.
fn best_match(line: &str, wanted: &str, before: &[&str]) -> Option<usize> {
    // Commands are left out: they aren't printed.
    let words: Vec<_> = words(line).filter(|(_, w)| !w.starts_with('\\')).collect();
    let mut best: Option<(usize, usize)> = None;
    for (index, (column, word)) in words.iter().enumerate() {
        if *word != wanted {
            continue;
        }
        let same = words[..index]
            .iter()
            .rev()
            .zip(before.iter().rev())
            .take_while(|((_, a), b)| a == *b)
            .count();
        if best.is_none_or(|(most, _)| same > most) {
            best = Some((same, *column));
        }
    }
    best.map(|(_, column)| column)
}

/// The words of a text and the commands in it, each with its position in characters.
fn words(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut rest = text;
    let mut column = 0;
    std::iter::from_fn(move || {
        loop {
            let first = rest.chars().next()?;
            let after_first = &rest[first.len_utf8()..];
            let length = if first == '\\' {
                let name = |c: char| !(c.is_ascii_alphabetic() || c == '@');
                match after_first.find(name).unwrap_or(after_first.len()) {
                    0 => 0,
                    length => length + 1,
                }
            } else {
                rest.find(|c: char| !c.is_alphanumeric())
                    .unwrap_or(rest.len())
            };
            if length == 0 {
                rest = after_first;
                column += 1;
                continue;
            }
            let (word, after) = rest.split_at(length);
            let at = column;
            rest = after;
            column += word.chars().count();
            return Some((at, word));
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "\\section{Intro}\n\
        The fox and the \\emph{dog} saw the cat, then the dog slept.\n\
        \n\
        \\begin{align}\n  a &= \\text{first} \\\\\n  b &= \\text{second}\n\\end{align}";

    /// The line, the column and the text of what is found.
    fn found(line: u32, word: Option<(&str, &str)>) -> (usize, usize, String) {
        let clicked = word.map(|(word, before)| ClickedText {
            word: word.into(),
            before: before.into(),
        });
        let range = locate(TEXT, line, clicked.as_ref());
        let before = &TEXT[..range.start];
        let line_start = before.rfind('\n').map_or(0, |at| at + 1);
        (
            before.matches('\n').count() + 1,
            range.start - line_start,
            TEXT[range].to_owned(),
        )
    }

    #[test]
    fn finds_the_clicked_word_in_its_line() {
        assert_eq!(found(2, Some(("cat", ""))), (2, 35, "cat".into()));
        assert_eq!(found(2, Some(("he", ""))), (2, 0, String::new()));
    }

    #[test]
    fn tells_repeated_words_apart_by_the_text_before_them() {
        let dog = |before| found(2, Some(("dog", before)));
        assert_eq!(dog("The fox and the "), (2, 22, "dog".into()));
        assert_eq!(dog("saw the cat, then the "), (2, 49, "dog".into()));
    }

    #[test]
    fn looks_at_nearby_lines_because_equations_are_recorded_at_their_end() {
        assert_eq!(found(7, Some(("first", ""))), (5, 13, "first".into()));
        assert_eq!(found(7, Some(("nowhere", ""))), (7, 0, String::new()));
    }

    #[test]
    fn copes_with_empty_lines_and_lines_that_are_gone() {
        assert_eq!(found(3, None), (2, 0, String::new()));
        assert_eq!(found(5, None), (5, 2, String::new()));
        assert_eq!(found(99, None), (7, 0, String::new()));
        assert_eq!(locate("", 1, None), 0..0);
    }

    #[test]
    fn counts_characters_rather_than_bytes() {
        let clicked = ClickedText {
            word: "là".into(),
            before: String::new(),
        };
        assert_eq!(locate("é\nété là", 2, Some(&clicked)), 6..8);
    }
}
