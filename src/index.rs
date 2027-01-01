//! Collects what autocomplete offers from a project's own files: labels, citation keys, and the
//! commands and environments it defines.

use std::collections::{HashMap, HashSet};

use crate::error::Result;
use crate::files::{Entry, EntryKind, list_tree, read_source};
use crate::paths::ProjectRoot;
use crate::project::without_comment;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct ProjectIndex {
    pub labels: Vec<Label>,
    pub citations: Vec<Citation>,
    pub commands: Vec<Command>,
    pub environments: Vec<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Label {
    pub name: String,
    /// Relative to the project.
    pub file: String,
    /// Counted from 1.
    pub line: usize,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Citation {
    pub key: String,
    pub title: String,
    /// Short, such as "Knuth et al."
    pub author: String,
    pub year: String,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Command {
    /// Without the backslash.
    pub name: String,
    /// How many arguments must be given.
    pub arguments: usize,
}

/// Reads the project's files. `unsaved` holds the text of files with edits that aren't on disk
/// yet, by their path in the project.
pub fn index_project(
    root: &ProjectRoot,
    unsaved: &HashMap<String, String>,
) -> Result<ProjectIndex> {
    let mut index = ProjectIndex::default();
    let tree = list_tree(root)?;
    visit(&tree.entries, &mut |entry| {
        let lower = entry.name.to_lowercase();
        let is_bib = lower.ends_with(".bib");
        if !is_bib
            && ![".tex", ".ltx", ".sty", ".cls"]
                .iter()
                .any(|e| lower.ends_with(e))
        {
            return;
        }
        // A file that can't be read just has nothing to offer.
        let read;
        let text = match unsaved.get(&entry.path) {
            Some(text) => text,
            None => match read_source(root, &entry.path) {
                Ok(text) => {
                    read = text;
                    &read
                }
                Err(_) => return,
            },
        };
        if is_bib {
            read_bibliography(text, &mut index);
        } else {
            read_tex(text, &entry.path, &mut index);
        }
    });

    let mut seen = HashSet::new();
    index.labels.retain(|label| seen.insert(label.name.clone()));
    seen.clear();
    index.citations.retain(|c| seen.insert(c.key.clone()));
    seen.clear();
    index.commands.retain(|c| seen.insert(c.name.clone()));
    seen.clear();
    index.environments.retain(|name| seen.insert(name.clone()));
    Ok(index)
}

fn visit(entries: &[Entry], use_file: &mut impl FnMut(&Entry)) {
    for entry in entries.iter().filter(|e| !e.is_build) {
        match entry.kind {
            EntryKind::Folder => visit(&entry.children, use_file),
            EntryKind::File => use_file(entry),
            _ => {}
        }
    }
}

// ---------------------------------------------------------------- LaTeX

fn read_tex(text: &str, file: &str, index: &mut ProjectIndex) {
    for (number, line) in text.lines().enumerate() {
        let mut rest = without_comment(line);
        while let Some(at) = rest.find('\\') {
            let after = &rest[at + 1..];
            let name = command_name(after);
            if name.is_empty() {
                // Skips the character after the backslash, so that "\\label" is a line break.
                rest = after
                    .get(after.chars().next().map_or(0, char::len_utf8)..)
                    .unwrap_or("");
                continue;
            }
            rest = &after[name.len()..];
            read_command(name, rest.trim_start_matches('*'), file, number + 1, index);
        }
    }
}

fn read_command(name: &str, rest: &str, file: &str, line: usize, index: &mut ProjectIndex) {
    match name {
        "label" => {
            if let Some((name, _)) = group(rest).filter(|(name, _)| is_plain(name)) {
                index.labels.push(Label {
                    name: name.trim().to_owned(),
                    file: file.to_owned(),
                    line,
                });
            }
        }
        "bibitem" => {
            let rest = option(rest).map_or(rest, |(_, rest)| rest);
            if let Some((key, _)) = group(rest).filter(|(key, _)| is_plain(key)) {
                index.citations.push(Citation {
                    key: key.trim().to_owned(),
                    ..Citation::default()
                });
            }
        }
        "newcommand" | "renewcommand" | "providecommand" | "DeclareRobustCommand" => {
            if let Some((name, rest)) = defined_command(rest) {
                let (count, rest) = option(rest).unwrap_or(("0", rest));
                let count: usize = count.trim().parse().unwrap_or(0);
                // A default value makes the first argument optional.
                let optional = usize::from(option(rest).is_some());
                add_command(name, count.saturating_sub(optional), index);
            }
        }
        "DeclareMathOperator" => {
            if let Some((name, _)) = defined_command(rest) {
                add_command(name, 0, index);
            }
        }
        "def" => {
            if let Some((name, rest)) = defined_command(rest)
                && let Some((parameters, _)) = rest.split_once('{')
            {
                add_command(name, parameters.matches('#').count(), index);
            }
        }
        "NewDocumentCommand"
        | "RenewDocumentCommand"
        | "ProvideDocumentCommand"
        | "DeclareDocumentCommand" => {
            if let Some((name, rest)) = defined_command(rest)
                && let Some((parameters, _)) = group(rest)
            {
                let required = parameters.split_whitespace().filter(|p| *p == "m").count();
                add_command(name, required, index);
            }
        }
        "newenvironment" | "newtheorem" | "NewDocumentEnvironment" => {
            if let Some((name, _)) = group(rest).filter(|(name, _)| is_plain(name)) {
                index.environments.push(name.trim().to_owned());
            }
        }
        _ => {}
    }
}

fn add_command(name: &str, arguments: usize, index: &mut ProjectIndex) {
    // Names with @ are for use inside packages.
    if !name.is_empty() && !name.contains('@') && arguments <= 9 {
        index.commands.push(Command {
            name: name.to_owned(),
            arguments,
        });
    }
}

fn command_name(text: &str) -> &str {
    let end = text
        .find(|c: char| !c.is_ascii_alphabetic() && c != '@')
        .unwrap_or(text.len());
    &text[..end]
}

/// Whether a name can be used as it is. Names inside definitions contain things like `#1`.
fn is_plain(name: &str) -> bool {
    !name.trim().is_empty() && !name.contains(['#', '\\', '{', '}'])
}

/// Splits `{name} rest`. The group must end on the same line.
fn group(text: &str) -> Option<(&str, &str)> {
    let inside = text.trim_start().strip_prefix('{')?;
    let mut depth = 0usize;
    for (at, c) in inside.char_indices() {
        match c {
            '{' => depth += 1,
            '}' if depth == 0 => return Some((&inside[..at], &inside[at + 1..])),
            '}' => depth -= 1,
            _ => {}
        }
    }
    None
}

fn option(text: &str) -> Option<(&str, &str)> {
    text.trim_start().strip_prefix('[')?.split_once(']')
}

/// Splits the command being defined from what follows, as in `{\name}[1]{...}` or `\name{...}`.
fn defined_command(text: &str) -> Option<(&str, &str)> {
    if let Some((inside, rest)) = group(text) {
        let name = inside.trim().strip_prefix('\\')?;
        return Some((command_name(name), rest));
    }
    let after = text.trim_start().strip_prefix('\\')?;
    let name = command_name(after);
    Some((name, &after[name.len()..]))
}

// ---------------------------------------------------------------- BibTeX

fn read_bibliography(text: &str, index: &mut ProjectIndex) {
    let mut rest = text;
    while let Some(at) = rest.find('@') {
        rest = &rest[at + 1..];
        let kind = command_name(rest);
        let body = rest[kind.len()..].trim_start();
        let Some(body) = body.strip_prefix(['{', '(']) else {
            continue;
        };
        if ["", "comment", "string", "preamble"].contains(&kind.to_lowercase().as_str()) {
            continue;
        }
        let Some(end) = body.find([',', '}', ')', '\n', '=']) else {
            continue;
        };
        let key = body[..end].trim();
        if key.is_empty() || key.contains(char::is_whitespace) || body[end..].starts_with('=') {
            continue;
        }
        let mut citation = Citation {
            key: key.to_owned(),
            ..Citation::default()
        };
        // After a mistake in one entry, the search goes on right behind its key.
        rest = &body[end..];
        rest = read_fields(rest, &mut citation).unwrap_or(rest);
        index.citations.push(citation);
    }
}

/// Reads `, name = value, ...` up to the end of the entry and returns what follows it.
fn read_fields<'a>(text: &'a str, citation: &mut Citation) -> Option<&'a str> {
    let mut rest = text;
    let mut date = String::new();
    loop {
        rest = rest.trim_start_matches(|c: char| c == ',' || c.is_whitespace());
        if let Some(after) = rest.strip_prefix(['}', ')']) {
            if citation.year.is_empty() {
                citation.year = date.chars().take(4).collect();
            }
            return Some(after);
        }
        let (name, after) = rest.split_once('=')?;
        let (value, after) = field_value(after)?;
        rest = after;
        match name.trim().to_lowercase().as_str() {
            "title" => citation.title = tidy(&value),
            "author" => citation.author = short_author(&value),
            "editor" if citation.author.is_empty() => citation.author = short_author(&value),
            "year" => citation.year = tidy(&value),
            "date" => date = tidy(&value),
            _ => {}
        }
    }
}

/// Reads `{...}`, `"..."` or a bare word, or several of them joined with `#`.
fn field_value(text: &str) -> Option<(String, &str)> {
    let mut value = String::new();
    let mut rest = text;
    loop {
        rest = rest.trim_start();
        let quoted = rest.starts_with('"');
        if quoted || rest.starts_with('{') {
            let mut depth = 0usize;
            let end = rest.char_indices().skip(1).find_map(|(at, c)| {
                match c {
                    '"' if quoted && depth == 0 => return Some(at),
                    '}' if !quoted && depth == 0 => return Some(at),
                    '{' => depth += 1,
                    '}' => depth = depth.saturating_sub(1),
                    _ => {}
                }
                None
            })?;
            value.push_str(&rest[1..end]);
            rest = &rest[end + 1..];
        } else {
            let end = rest.find([',', '}', ')', '#', '\n'])?;
            value.push_str(rest[..end].trim());
            rest = &rest[end..];
        }
        match rest.trim_start().strip_prefix('#') {
            Some(after) => rest = after,
            None => return Some((value, rest)),
        }
    }
}

fn tidy(value: &str) -> String {
    let plain = value.replace(['{', '}'], "").replace('~', " ");
    plain.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The last name of the first author, and whether there are more.
fn short_author(value: &str) -> String {
    let all = value.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut authors = all.split(" and ");
    let first = authors.next().unwrap_or_default();
    let last_name = match first.split_once(',') {
        Some((last, _)) => tidy(last),
        // Braces keep the name of an organisation in one piece.
        None if first.starts_with('{') && first.ends_with('}') => tidy(first),
        None => tidy(first)
            .rsplit(' ')
            .next()
            .unwrap_or_default()
            .to_owned(),
    };
    if authors.next().is_some() {
        format!("{last_name} et al.")
    } else {
        last_name
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::fs;

    fn index(files: &[(&str, &str)], unsaved: &[(&str, &str)]) -> ProjectIndex {
        let tmp = tempfile::tempdir().unwrap();
        for (path, content) in files {
            let path = tmp.path().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        }
        let unsaved = unsaved
            .iter()
            .map(|(path, text)| ((*path).to_owned(), (*text).to_owned()))
            .collect();
        index_project(&ProjectRoot::open(tmp.path()).unwrap(), &unsaved).unwrap()
    }

    fn labels(index: &ProjectIndex) -> Vec<(&str, &str, usize)> {
        let labels = index.labels.iter();
        labels.map(|l| (&*l.name, &*l.file, l.line)).collect()
    }

    #[test]
    fn finds_labels_in_every_file_and_prefers_unsaved_text() {
        let found = index(
            &[
                (
                    "main.tex",
                    "\\section{A}\\label{sec:a}\n% \\label{no}\n\\label{sec:a}",
                ),
                ("ch/one.tex", "old \\label{old}"),
                ("build/copy.tex", "\\label{built}"),
                ("notes.txt", "\\label{text}"),
            ],
            &[("ch/one.tex", "x\\\\label{no} \\label{eq:é b}\n\\label{#1}")],
        );
        assert_eq!(
            labels(&found),
            [("eq:é b", "ch/one.tex", 1), ("sec:a", "main.tex", 1)]
        );
    }

    #[test]
    fn finds_definitions_and_counts_their_arguments() {
        let found = index(
            &[(
                "a.sty",
                "\\newcommand{\\R}{\\mathbb{R}}\n\\newcommand*\\norm[1]{x}\n\
                 \\renewcommand{\\opt}[3][d]{x}\n\\DeclareMathOperator*{\\argmax}{arg}\n\
                 \\def\\pair#1#2{x}\n\\NewDocumentCommand{\\new}{s o m m}{x}\n\
                 \\newcommand{\\in@side}{x}\n\\newtheorem{lemma}{Lemma}\n\
                 \\newenvironment{box*}{a}{b}\n\\newcommand",
            )],
            &[],
        );
        let commands: Vec<_> = found
            .commands
            .iter()
            .map(|c| (&*c.name, c.arguments))
            .collect();
        assert_eq!(
            commands,
            [
                ("R", 0),
                ("norm", 1),
                ("opt", 2),
                ("argmax", 0),
                ("pair", 2),
                ("new", 2)
            ]
        );
        assert_eq!(found.environments, ["lemma", "box*"]);
    }

    #[test]
    fn reads_bibliographies() {
        let bib = r#"
@comment{ignored, title = {x}}
@string{acm = "ACM"}
@Book{knuth84,
  author = {Donald E. Knuth},
  title  = "The {\TeX}book {"}quoted{"}",
  year   = 1984,
}
@article{ lamport:94 , title={A
   {Nested {Title}}}, author="Lamport, Leslie and Someone Else and A. Third",
   date = {1994-05-01}, note = "a " # acm # { b}}
@misc{who, author = {{World Health Organization}}, year = {2020}}
@misc{nofields}
@online(paren, title = {Round}, year = 2001)
mail me@example.org
"#;
        let found = index(
            &[("refs.bib", bib), ("m.tex", "\\bibitem[K]{manual} x")],
            &[],
        );
        let all: Vec<_> = found
            .citations
            .iter()
            .map(|c| (&*c.key, &*c.author, &*c.year, &*c.title))
            .collect();
        assert_eq!(
            all,
            [
                ("manual", "", "", ""),
                ("knuth84", "Knuth", "1984", "The \\TeXbook \"quoted\""),
                ("lamport:94", "Lamport et al.", "1994", "A Nested Title"),
                ("who", "World Health Organization", "2020", ""),
                ("nofields", "", "", ""),
                ("paren", "", "2001", "Round"),
            ]
        );
    }

    #[test]
    fn one_broken_entry_does_not_hide_the_next() {
        let bib = "@book{first, title = {never closed,\n year = 1990\n@book{second, title={Fine}}\n@book{";
        let found = index(&[("refs.bib", bib)], &[]);
        let keys: Vec<_> = found.citations.iter().map(|c| &*c.key).collect();
        assert_eq!(keys, ["first", "second"]);
        assert_eq!(found.citations[1].title, "Fine");
    }
}
