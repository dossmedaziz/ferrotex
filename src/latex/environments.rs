//! Finding out which environments are open.

/// Whether the end of `before`, a piece of one line, is inside a comment.
pub fn in_comment(before: &str) -> bool {
    let mut escaped = false;
    for c in before.chars() {
        match c {
            '\\' => escaped = !escaped,
            '%' if !escaped => return true,
            _ => escaped = false,
        }
    }
    false
}

struct Mark<'a> {
    opens: bool,
    name: &'a str,
    from: usize,
}

fn marks(text: &str) -> Vec<Mark<'_>> {
    let mut found = Vec::new();
    for (from, _) in text.match_indices('\\') {
        let rest = &text[from + 1..];
        let (opens, rest) = if let Some(rest) = rest.strip_prefix("begin") {
            (true, rest)
        } else if let Some(rest) = rest.strip_prefix("end") {
            (false, rest)
        } else {
            continue;
        };
        let Some(rest) = rest.trim_start().strip_prefix('{') else {
            continue;
        };
        let Some(end) = rest.find(['{', '}', '\n']) else {
            continue;
        };
        if !rest[end..].starts_with('}') {
            continue;
        }
        let line_start = text[..from].rfind('\n').map_or(0, |at| at + 1);
        let before = &text[line_start..from];
        // An odd number of backslashes before it makes this a line break and plain text.
        if in_comment(before) || backslashes_at_end(before) % 2 == 1 {
            continue;
        }
        found.push(Mark {
            opens,
            name: &rest[..end],
            from,
        });
    }
    found
}

pub fn backslashes_at_end(text: &str) -> usize {
    text.len() - text.trim_end_matches('\\').len()
}

/// Whether an environment that begins at `at` still needs its `\end`. Counting over the whole
/// text rather than looking for the next `\end` gets it right inside another of the same name.
pub fn needs_end(text: &str, name: &str, at: usize) -> bool {
    let others = marks(text)
        .into_iter()
        .filter(|mark| mark.name == name && mark.from != at)
        .map(|mark| if mark.opens { 1 } else { -1 })
        .sum::<i64>();
    others + 1 > 0
}

/// The names of the environments that are open at the end of `text`, innermost first.
pub fn open_environments(text: &str) -> Vec<&str> {
    let mut open = Vec::new();
    for mark in marks(text) {
        if mark.opens {
            open.push(mark.name);
        } else if let Some(at) = open.iter().rposition(|name| *name == mark.name) {
            open.truncate(at);
        }
    }
    open.reverse();
    open
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_comments_from_percent_signs() {
        assert!(in_comment("a % b"));
        assert!(!in_comment("5\\% b"));
        assert!(in_comment("a \\\\% b"));
    }

    #[test]
    fn copes_with_ends_that_do_not_match() {
        assert!(open_environments("\\begin{a}\\begin{b}\\end{a}\\end{c}").is_empty());
        assert!(needs_end("\\begin{a}\\end{b}", "a", 0));
        assert_eq!(open_environments("\\\\begin{a} \\begin{b"), [""; 0]);
    }
}
