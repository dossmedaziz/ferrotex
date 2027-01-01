//! Autocomplete for LaTeX, and closing `\begin{...}` with its `\end{...}`.

use std::collections::HashSet;
use std::ops::Range;
use std::sync::LazyLock;

use super::catalog;
use super::environments::{backslashes_at_end, in_comment, needs_end, open_environments};
use crate::index::ProjectIndex;

/// Text to insert. Tab goes from one field to the next.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Piece {
    Text(String),
    /// A place to fill in, with what it holds at first.
    Field(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    Command,
    /// The argument of `\begin`. Brings the rest of the environment along.
    Environment,
    /// Something else in braces, such as a label.
    Name,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suggestion {
    pub label: String,
    /// Shown next to the label.
    pub detail: String,
    /// Shown when the suggestion is selected.
    pub info: String,
    pub kind: Kind,
    /// Better placed than its spelling alone deserves.
    favourite: bool,
}

impl Suggestion {
    fn new(kind: Kind, label: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            detail: detail.into(),
            info: String::new(),
            kind,
            favourite: false,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Suggestions {
    /// What has been typed so far, which is replaced. It ends at the cursor.
    pub typed: String,
    /// The best ones first.
    pub options: Vec<Suggestion>,
}

const THIS_PROJECT: &str = "this project";
/// More than anybody would scroll through.
const MOST_OPTIONS: usize = 200;

static COMMANDS: LazyLock<Vec<Suggestion>> = LazyLock::new(|| {
    catalog::commands()
        .map(|command| Suggestion {
            favourite: command.favourite,
            ..Suggestion::new(
                Kind::Command,
                command.label,
                command.symbol.unwrap_or_default(),
            )
        })
        .collect()
});

/// What fits at the end of `before`, the text in front of the cursor. Typing only a backslash
/// gives nothing unless the user asked for suggestions.
pub fn suggest(before: &str, index: &ProjectIndex, asked: bool) -> Option<Suggestions> {
    let line = &before[before.rfind('\n').map_or(0, |at| at + 1)..];
    if in_comment(line) {
        return None;
    }
    if let Some(name) = command_at_end(line) {
        return (asked || !name.is_empty())
            .then(|| rank(&format!("\\{name}"), command_options(index)))
            .flatten();
    }
    let (command, typed) = argument_at_end(line)?;
    match command {
        "begin" => rank(typed, environment_options(index)),
        "end" => {
            let mut seen = HashSet::new();
            let open = open_environments(&before[..before.len() - typed.len()]);
            let options = open
                .into_iter()
                .filter(|name| seen.insert(*name) && score(typed, name).is_some())
                .map(|name| Suggestion::new(Kind::Name, name, ""))
                .collect();
            found(typed, options)
        }
        _ => {
            let lower = command.to_ascii_lowercase();
            let refers = lower.ends_with("ref") || lower.ends_with("refrange");
            let typed = typed[typed.rfind(',').map_or(0, |at| at + 1)..].trim_start();
            if lower.contains("cite") {
                rank(typed, citation_options(index))
            } else if refers && !["href", "hyperref"].contains(&command) {
                rank(typed, label_options(index))
            } else {
                None
            }
        }
    }
}

/// The name of the command being typed at the end of a line, without its backslash.
fn command_at_end(line: &str) -> Option<&str> {
    let start = line
        .trim_end_matches(|c: char| c.is_ascii_alphabetic() || c == '@')
        .len();
    // "\\" is a line break, and what follows it is ordinary text.
    (backslashes_at_end(&line[..start]) % 2 == 1).then(|| &line[start..])
}

/// What the braces around the end of a line belong to: `\name[...]{first,second`.
fn argument_at_end(line: &str) -> Option<(&str, &str)> {
    let brace = line.rfind('{')?;
    let typed = &line[brace + 1..];
    if typed.contains('}') {
        return None;
    }
    let mut command = line[..brace].trim_end();
    for _ in 0..2 {
        if let Some(inside) = command.strip_suffix(']') {
            command = inside[..inside.rfind('[')?].trim_end();
        }
    }
    let command = command.strip_suffix('*').unwrap_or(command);
    let start = command
        .trim_end_matches(|c: char| c.is_ascii_alphabetic())
        .len();
    let name = &command[start..];
    (command[..start].ends_with('\\') && !name.is_empty()).then_some((name, typed))
}

fn command_options(index: &ProjectIndex) -> Vec<Suggestion> {
    let bare = |label: &str| label.split(['{', '[', '<']).next().map(str::to_owned);
    let known: HashSet<_> = COMMANDS.iter().filter_map(|c| bare(&c.label)).collect();
    let own = index
        .commands
        .iter()
        .filter(|command| !known.contains(&format!("\\{}", command.name)))
        .map(|command| Suggestion {
            favourite: true,
            ..Suggestion::new(
                Kind::Command,
                format!("\\{}{}", command.name, "{}".repeat(command.arguments)),
                THIS_PROJECT,
            )
        });
    own.chain(COMMANDS.iter().cloned()).collect()
}

fn environment_options(index: &ProjectIndex) -> Vec<Suggestion> {
    let known: Vec<_> = catalog::environments().map(|e| e.name).collect();
    let own = index
        .environments
        .iter()
        .filter(|name| !known.contains(&name.as_str()))
        .map(|name| Suggestion::new(Kind::Environment, name, THIS_PROJECT));
    let all = known
        .iter()
        .map(|name| Suggestion::new(Kind::Environment, *name, ""));
    own.chain(all).collect()
}

fn label_options(index: &ProjectIndex) -> Vec<Suggestion> {
    let option = |label: &crate::index::Label| {
        let place = format!("{}:{}", label.file, label.line);
        Suggestion::new(Kind::Name, &label.name, place)
    };
    index.labels.iter().map(option).collect()
}

fn citation_options(index: &ProjectIndex) -> Vec<Suggestion> {
    let option = |entry: &crate::index::Citation| {
        let parts: Vec<_> = [&entry.author, &entry.year]
            .into_iter()
            .filter(|part| !part.is_empty())
            .map(String::as_str)
            .collect();
        Suggestion {
            info: entry.title.clone(),
            ..Suggestion::new(Kind::Name, &entry.key, parts.join(", "))
        }
    };
    index.citations.iter().map(option).collect()
}

// ---------------------------------------------------------------- ranking

/// How well a suggestion matches, or `None` if it doesn't. Lower is better.
fn score(typed: &str, label: &str) -> Option<u32> {
    if typed.is_empty() || label.starts_with(typed) {
        return Some(0);
    }
    let (typed, label) = (typed.to_lowercase(), label.to_lowercase());
    if label.starts_with(&typed) {
        return Some(2);
    }
    let (typed, label) = (
        typed.trim_start_matches('\\'),
        label.trim_start_matches('\\'),
    );
    if label.contains(typed) {
        return Some(4);
    }
    // Letters that follow each other with gaps, such as "sbsc" for "subsection".
    let mut letters = label.chars();
    let first = typed.chars().next() == label.chars().next();
    (first && typed.chars().all(|c| letters.any(|l| l == c))).then_some(6)
}

fn rank(typed: &str, options: Vec<Suggestion>) -> Option<Suggestions> {
    let mut scored: Vec<_> = options
        .into_iter()
        .filter_map(|option| {
            let score = score(typed, &option.label)?;
            Some((score + u32::from(!option.favourite), option))
        })
        .collect();
    scored.sort_by(|(a, x), (b, y)| a.cmp(b).then_with(|| x.label.cmp(&y.label)));
    scored.truncate(MOST_OPTIONS);
    found(
        typed,
        scored.into_iter().map(|(_, option)| option).collect(),
    )
}

fn found(typed: &str, options: Vec<Suggestion>) -> Option<Suggestions> {
    (!options.is_empty()).then(|| Suggestions {
        typed: typed.to_owned(),
        options,
    })
}

// ---------------------------------------------------------------- inserting

#[derive(Debug, PartialEq, Eq)]
pub struct Insertion {
    pub replace: Range<usize>,
    pub pieces: Vec<Piece>,
    /// Whether the cursor ends up in braces that have suggestions of their own.
    pub suggest_again: bool,
}

/// What choosing a suggestion does to `text`, with the cursor at `cursor`.
pub fn insertion(text: &str, cursor: usize, typed: &str, chosen: &Suggestion) -> Insertion {
    let from = cursor.saturating_sub(typed.len());
    let after = &text[cursor..];
    let label = chosen.label.as_str();
    // Step over a brace that is there already.
    let to = cursor + usize::from(chosen.kind != Kind::Command && after.starts_with('}'));
    let mut pieces = Vec::new();
    match chosen.kind {
        Kind::Command => {
            pieces = command_pieces(label);
            let suggest_again = has_suggestions(label);
            // Tab leaves the last bracket, except where it should accept a suggestion instead.
            if pieces.len() > 1 && !suggest_again {
                pieces.push(Piece::Field(String::new()));
            }
            return Insertion {
                replace: from..to,
                pieces,
                suggest_again,
            };
        }
        Kind::Name => {
            let closed = if to > cursor { "}" } else { "" };
            pieces.push(Piece::Text(format!("{label}{closed}")));
        }
        Kind::Environment => {
            let begin = text[..from].rfind("\\begin").unwrap_or(from);
            let rest = after.split('\n').next().unwrap_or_default();
            let alone = rest[to - cursor..].trim().is_empty();
            pieces.push(Piece::Text(format!("{label}}}")));
            if alone && needs_end(text, label, begin) {
                let known = catalog::environments().find(|e| e.name == label);
                let (arguments, body) = known.map_or(("", ""), |e| (e.arguments, e.body));
                pieces.extend(template(arguments));
                pieces.push(Piece::Text("\n".into()));
                pieces.extend(template(match (label, body) {
                    ("document", "") => "${}",
                    (_, "") => "\t${}",
                    _ => body,
                }));
                pieces.push(Piece::Text(format!("\n\\end{{{label}}}")));
            }
        }
    }
    Insertion {
        replace: from..to,
        pieces,
        suggest_again: false,
    }
}

fn has_suggestions(label: &str) -> bool {
    let Some(name) = label.strip_suffix("{}") else {
        return false;
    };
    let name = name.trim_start_matches('\\').trim_end_matches('*');
    name.chars().all(|c| c.is_ascii_alphabetic())
        && (["begin", "end"].contains(&name) || name.contains("ref") || name.contains("cite"))
}

/// Makes a field of every empty pair of brackets.
fn command_pieces(label: &str) -> Vec<Piece> {
    let mut pieces = Vec::new();
    let mut rest = label;
    while let Some(at) = ["{}", "[]", "<>"].iter().filter_map(|b| rest.find(b)).min() {
        let (before, after) = rest.split_at(at + 1);
        pieces.push(Piece::Text(before.to_owned()));
        pieces.push(Piece::Field(String::new()));
        rest = after;
    }
    if !rest.is_empty() {
        pieces.push(Piece::Text(rest.to_owned()));
    }
    pieces
}

/// Reads a text with fields written as `${...}`.
fn template(text: &str) -> Vec<Piece> {
    let mut pieces = Vec::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once("${") {
        let (field, after) = after.split_once('}').unwrap_or((after, ""));
        if !before.is_empty() {
            pieces.push(Piece::Text(before.to_owned()));
        }
        pieces.push(Piece::Field(field.to_owned()));
        rest = after;
    }
    if !rest.is_empty() {
        pieces.push(Piece::Text(rest.to_owned()));
    }
    pieces
}

// ---------------------------------------------------------------- closing environments

/// Environments whose content isn't indented.
const FLUSH: [&str; 7] = [
    "document",
    "verbatim",
    "Verbatim",
    "lstlisting",
    "minted",
    "comment",
    "filecontents",
];

/// What pressing Enter after `\begin{name}` inserts: the text before the cursor and the text
/// after it. Nothing if the environment is closed already.
pub fn close_on_enter(text: &str, cursor: usize, step: &str) -> Option<(String, String)> {
    let start = text[..cursor].rfind('\n').map_or(0, |at| at + 1);
    let before = text[start..cursor].trim_end();
    let after = text[cursor..].split('\n').next().unwrap_or_default();
    if !after.trim().is_empty() || in_comment(before) {
        return None;
    }
    let begin = before.rfind("\\begin{")?;
    let (name, arguments) = before[begin + "\\begin{".len()..].split_once('}')?;
    if name.is_empty() || name.contains(['{', '\\']) {
        return None;
    }
    // After the name there may be arguments, such as {tabular}{ll}, but no other text.
    let arguments = arguments.trim();
    let only_arguments = arguments.is_empty()
        || (arguments.starts_with(['{', '[', '<'])
            && arguments.ends_with(['}', ']', '>'])
            && !arguments.contains("\\end"));
    if !only_arguments || !needs_end(text, name, start + begin) {
        return None;
    }
    let line = &text[start..cursor];
    let indent = &line[..line.len() - line.trim_start().len()];
    let plain = name.trim_end_matches('*');
    let step = if FLUSH.contains(&plain) { "" } else { step };
    let item = if ["itemize", "enumerate"].contains(&plain) {
        "\\item "
    } else {
        ""
    };
    Some((
        format!("\n{indent}{step}{item}"),
        format!("\n{indent}\\end{{{name}}}"),
    ))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::index::{Citation, Command, Label};

    fn index() -> ProjectIndex {
        ProjectIndex {
            labels: vec![Label {
                name: "sec:intro".into(),
                file: "a.tex".into(),
                line: 3,
            }],
            citations: vec![Citation {
                key: "knuth84".into(),
                title: "The TeXbook".into(),
                author: "Knuth".into(),
                year: "1984".into(),
            }],
            commands: vec![Command {
                name: "norm".into(),
                arguments: 1,
            }],
            environments: vec!["claim".into()],
        }
    }

    fn labels(before: &str) -> Vec<String> {
        suggest(before, &index(), false)
            .map(|found| found.options.into_iter().map(|o| o.label).collect())
            .unwrap_or_default()
    }

    #[test]
    fn offers_commands_after_a_backslash_but_not_after_a_line_break() {
        let found = suggest("Some \\fr", &index(), false).unwrap();
        assert_eq!(found.typed, "\\fr");
        assert_eq!(found.options[0].label, "\\frac{}{}");
        assert!(labels("a \\\\fr").is_empty());
        assert!(!labels("\\\\\\fr").is_empty());
        assert!(labels("\\").is_empty());
        assert!(suggest("\\", &index(), true).is_some());
        assert_eq!(labels("\\subsec")[0], "\\subsection{}");
        assert!(labels("\\no").contains(&"\\norm{}".to_owned()));
    }

    #[test]
    fn offers_labels_and_citation_keys_also_as_the_second_of_a_list() {
        assert_eq!(labels("see \\ref{"), ["sec:intro"]);
        assert_eq!(
            suggest("\\cref{a, se", &index(), false).unwrap().typed,
            "se"
        );
        for text in ["\\cite[p.~3]{knu", "\\parencite[see][3]{", "\\cite*{84"] {
            assert_eq!(labels(text), ["knuth84"], "{text}");
        }
    }

    #[test]
    fn stays_quiet_in_comments_link_addresses_and_ordinary_text() {
        for text in ["% \\ref{", "\\href{", "plain wo", "\\textbf{wo", "\\ref{a}"] {
            assert!(labels(text).is_empty(), "{text}");
        }
        assert!(!labels("50\\% \\ref{").is_empty());
    }

    #[test]
    fn offers_environments_and_the_open_ones_after_end() {
        assert_eq!(labels("\\begin{cl")[0], "claim");
        assert!(labels("\\begin{").contains(&"itemize".to_owned()));
        let text = "\\begin{figure}\n\\begin{center}\n\\begin{tabular}\n\\end{tabular}\n\\end{";
        assert_eq!(labels(text), ["center", "figure"]);
    }

    /// Chooses the first suggestion at "|" and writes fields as `<...>`.
    fn choose(marked: &str) -> (String, bool) {
        let cursor = marked.find('|').unwrap();
        let text = marked.replace('|', "");
        let found = suggest(&text[..cursor], &index(), false).unwrap();
        let result = insertion(&text, cursor, &found.typed, &found.options[0]);
        let inserted: String = result
            .pieces
            .iter()
            .map(|piece| match piece {
                Piece::Text(text) => text.clone(),
                Piece::Field(text) => format!("<{text}>"),
            })
            .collect();
        let mut after = text;
        after.replace_range(result.replace, &inserted);
        (after, result.suggest_again)
    }

    #[test]
    fn inserts_commands_with_fields() {
        assert_eq!(
            choose("a \\frac| b"),
            ("a \\frac{<>}{<>}<> b".into(), false)
        );
        assert_eq!(choose("\\cite|"), ("\\cite{<>}".into(), true));
        assert_eq!(choose("\\centering|"), ("\\centering".into(), false));
    }

    #[test]
    fn inserts_names_and_steps_over_the_brace() {
        assert_eq!(choose("\\ref{se|} x").0, "\\ref{sec:intro} x");
        assert_eq!(choose("\\ref{se|").0, "\\ref{sec:intro");
    }

    #[test]
    fn inserts_the_rest_of_an_environment_if_it_is_missing() {
        assert_eq!(
            choose("\\begin{tabular|}").0,
            "\\begin{tabular}{<lll>}\n\t<>\n\\end{tabular}"
        );
        assert_eq!(
            choose("\\begin{quot|}\n\\end{quotation}\n\\begin{quote}").0,
            "\\begin{quotation}\n\\end{quotation}\n\\begin{quote}"
        );
        assert_eq!(choose("\\begin{itemi|} text").0, "\\begin{itemize} text");
        let figure = choose("\\begin{figure|}").0;
        assert!(
            figure.contains("\t\\label{fig:<>}\n\\end{figure}"),
            "{figure}"
        );
    }

    fn enter(marked: &str) -> Option<String> {
        let cursor = marked.find('|').unwrap();
        let text = marked.replace('|', "");
        let (before, after) = close_on_enter(&text, cursor, "  ")?;
        let rest = text[cursor..].trim_start_matches(' ');
        Some(format!("{}{before}|{after}{rest}", &text[..cursor]))
    }

    #[test]
    fn enter_adds_the_end_with_the_same_indentation() {
        assert_eq!(
            enter("  \\begin{center}|").unwrap(),
            "  \\begin{center}\n    |\n  \\end{center}"
        );
        assert_eq!(
            enter("\\begin{tabular}{p{3cm}l}|  ").unwrap(),
            "\\begin{tabular}{p{3cm}l}\n  |\n\\end{tabular}"
        );
        assert_eq!(
            enter("\\begin{itemize}|").unwrap(),
            "\\begin{itemize}\n  \\item |\n\\end{itemize}"
        );
        assert_eq!(
            enter("\\begin{verbatim}|").unwrap(),
            "\\begin{verbatim}\n|\n\\end{verbatim}"
        );
    }

    #[test]
    fn enter_leaves_closed_environments_and_other_text_alone() {
        assert!(enter("\\begin{center}|\nx\n\\end{center}").is_none());
        assert!(enter("\\begin{center}|\n% \\end{center}").is_some());
        for text in [
            "text|",
            "\\begin{a} text|",
            "\\begin{a}| text",
            "% \\begin{a}|",
            "\\begin{a}x\\end{a}|",
        ] {
            assert!(enter(text).is_none(), "{text}");
        }
        assert_eq!(
            enter("\\begin{itemize}\n\\begin{itemize}|\n\\end{itemize}").unwrap(),
            "\\begin{itemize}\n\\begin{itemize}\n  \\item |\n\\end{itemize}\n\\end{itemize}"
        );
    }
}
