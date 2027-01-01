//! Turns the logs of LaTeX, BibTeX and Biber into a list of problems with a file and a line.
//!
//! LaTeX logs are meant for people. Errors name their file, but a warning only says "on input
//! line 5", so the parser follows the brackets with which TeX reports opening and closing files.

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path};

use crate::files::{BUILD_DIR, read_text};
use crate::paths::ProjectRoot;

/// More than anybody will read. Errors come first, so they are never the ones cut off.
pub const MAX_PROBLEMS: usize = 1000;
/// How far to look for the line number that belongs to an error.
const MAX_CONTEXT: usize = 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Severity {
    Error,
    Warning,
    /// Lines that are too wide or too loose. Usually harmless, and often numerous.
    Layout,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Problem {
    pub severity: Severity,
    pub message: String,
    /// The text TeX was reading when it noticed the problem.
    pub source: Option<String>,
    /// Relative to the project. `None` when the problem isn't in one of its files.
    pub file: Option<String>,
    pub line: Option<u32>,
}

/// Lists the problems in `log`, and in `bibliography_log` if there is one.
pub fn find_problems(
    root: &ProjectRoot,
    main_file: &str,
    log: &str,
    bibliography_log: Option<&str>,
) -> Vec<Problem> {
    let sources = Sources {
        root,
        folder: main_file.rsplit_once('/').map_or("", |(folder, _)| folder),
    };
    let mut parser = LogParser {
        sources: &sources,
        main_file,
        open: Vec::new(),
        seen: Vec::new(),
        runaway: None,
        problems: Vec::new(),
    };
    parser.run(log);
    let mut problems = parser.problems;
    if let Some(log) = bibliography_log {
        problems.extend(bibliography_problems(&sources, log));
    }

    let failed = problems.iter().any(|p| p.severity == Severity::Error);
    let mut seen = HashSet::new();
    problems.retain(|problem| {
        // Another run is latexmk's job, which it can't do while there are errors.
        let rerun = failed && problem.message.to_lowercase().contains("rerun")
            || failed && problem.message.contains("(re)run");
        // These only sum up what other warnings say in detail.
        let summary = [
            "There were undefined references",
            "There were multiply-defined labels",
            "Some font shapes were not available",
        ]
        .iter()
        .any(|text| problem.message.starts_with(text));
        !rerun && !summary && seen.insert(problem.clone())
    });
    problems.sort_by_key(|problem| problem.severity);
    problems.truncate(MAX_PROBLEMS);
    problems
}

/// Looks up project files by the names that TeX prints.
struct Sources<'a> {
    root: &'a ProjectRoot,
    /// Folder of the main file, which is where TeX runs.
    folder: &'a str,
}

impl Sources<'_> {
    /// The project path of a file named in a log, if it exists and belongs to the project.
    fn locate(&self, printed: &str) -> Option<String> {
        let printed = Path::new(printed);
        let from_root = match printed.strip_prefix(self.root.path()) {
            Ok(inside) => inside.to_path_buf(),
            Err(_) if printed.is_absolute() => return None,
            Err(_) => Path::new(self.folder).join(printed),
        };
        let mut parts = Vec::new();
        for component in from_root.components() {
            match component {
                Component::Normal(name) => parts.push(name.to_str()?),
                Component::CurDir => {}
                Component::ParentDir => {
                    parts.pop()?;
                }
                Component::RootDir | Component::Prefix(_) => return None,
            }
        }
        let path = parts.join("/");
        let real = self.root.resolve_existing(&path).ok()?;
        real.is_file().then_some(path)
    }

    /// The last line, counted from 1, that satisfies `matches`, looking no further than `limit`.
    fn last_line(
        &self,
        file: &str,
        limit: Option<u32>,
        matches: impl Fn(&str) -> bool,
    ) -> Option<u32> {
        let text = read_text(self.root, file).ok()?.content;
        let limit = limit.map_or(usize::MAX, |line| line as usize);
        let index = text
            .lines()
            .take(limit)
            .enumerate()
            .filter(|(_, line)| matches(line))
            .last()?
            .0;
        u32::try_from(index + 1).ok()
    }
}

enum Frame {
    /// A file of the project.
    File(String),
    /// A file from somewhere else, such as an installed package.
    Outside,
    /// An ordinary bracket in a message.
    Text,
}

struct LogParser<'a> {
    sources: &'a Sources<'a>,
    main_file: &'a str,
    /// The brackets that are open at this point of the log.
    open: Vec<Frame>,
    /// Every project file that was read, apart from generated ones.
    seen: Vec<String>,
    /// What TeX swallowed while looking for a closing brace, reported just before an error.
    runaway: Option<String>,
    problems: Vec<Problem>,
}

impl LogParser<'_> {
    fn run(&mut self, log: &str) {
        let lines: Vec<&str> = log.lines().collect();
        let mut at = 0;
        while let Some(line) = lines.get(at) {
            if line.starts_with("Here is how much of TeX's memory") {
                break;
            }
            at = if self.error_start(line).is_some() {
                self.error(&lines, at)
            } else if let Some(text) = warning_text(line) {
                self.warning(&lines, at, text)
            } else if line.starts_with("Overfull \\") || line.starts_with("Underfull \\") {
                self.layout(&lines, at)
            } else if line.starts_with("Missing character: ") {
                self.add_here(Severity::Warning, (*line).to_owned(), None);
                at + 1
            } else if line.starts_with("Runaway ") {
                self.runaway = lines.get(at + 1).map(|text| text.trim().to_owned());
                at + 2
            } else {
                self.follow_files(line);
                at + 1
            };
        }
        self.locate_labels();
    }

    /// TeX compares labels when it reads them back, before or after everything else, so it
    /// doesn't say where a duplicate is.
    fn locate_labels(&mut self) {
        for problem in &mut self.problems {
            let label = problem
                .message
                .strip_prefix("Label `")
                .and_then(|rest| rest.strip_suffix("' multiply defined."));
            let Some(label) = label else { continue };
            let command = format!("\\label{{{label}}}");
            let found = self.seen.iter().rev().find_map(|file| {
                let has_label = |text: &str| text.contains(&command);
                Some((file, self.sources.last_line(file, None, has_label)?))
            });
            if let Some((file, line)) = found {
                problem.file = Some(file.clone());
                problem.line = Some(line);
            }
        }
    }

    // ------------------------------------------------------------ which file is being read

    fn follow_files(&mut self, line: &str) {
        let mut rest = line;
        while let Some(at) = rest.find(['(', ')']) {
            let after = &rest[at + 1..];
            if rest[at..].starts_with(')') {
                self.open.pop();
                rest = after;
            } else {
                let (frame, used) = self.opened(after);
                if let Frame::File(path) = &frame
                    && !is_generated(path)
                    && !self.seen.contains(path)
                {
                    self.seen.push(path.clone());
                }
                self.open.push(frame);
                rest = &after[used..];
            }
        }
    }

    /// Works out what an opening bracket stands for, and how much text after it is a file name.
    fn opened(&self, after: &str) -> (Frame, usize) {
        // LuaTeX puts names with spaces in quotes.
        if let Some(quoted) = after.strip_prefix('"')
            && let Some(end) = quoted.find('"')
        {
            let file = self.sources.locate(&quoted[..end]);
            return (file.map_or(Frame::Outside, Frame::File), end + 2);
        }
        // The others don't, so the name ends wherever that makes it an existing file.
        let ends: Vec<usize> = after
            .match_indices([' ', '(', ')', '[', '{', '<'])
            .map(|(at, _)| at)
            .take(20)
            .chain([after.len()])
            .filter(|end| after[..*end].contains('.'))
            .collect();
        for end in ends.into_iter().rev() {
            if let Some(file) = self.sources.locate(&after[..end]) {
                return (Frame::File(file), end);
            }
        }
        if ["/", "./", "../"].iter().any(|p| after.starts_with(p)) {
            (Frame::Outside, 0)
        } else {
            (Frame::Text, 0)
        }
    }

    /// Where TeX is reading. A line number inside a package or a generated file is no help, so
    /// then only the project file that led there is given.
    fn place(&self, line: Option<u32>) -> (Option<String>, Option<u32>) {
        let mut direct = true;
        for frame in self.open.iter().rev() {
            match frame {
                Frame::File(path) if !is_generated(path) => {
                    return (Some(path.clone()), line.filter(|_| direct));
                }
                Frame::File(_) | Frame::Outside => direct = false,
                Frame::Text => {}
            }
        }
        let line = line.filter(|_| direct);
        (Some(self.main_file.to_owned()), line)
    }

    fn add_here(&mut self, severity: Severity, message: String, line: Option<u32>) {
        let (file, line) = self.place(line);
        self.problems.push(Problem {
            severity,
            message,
            source: None,
            file,
            line,
        });
    }

    // ------------------------------------------------------------ errors

    /// Splits `./file.tex:12: message` or `! message`.
    fn error_start<'l>(&self, line: &'l str) -> Option<(Option<(&'l str, u32)>, &'l str)> {
        if let Some(message) = line.strip_prefix('!') {
            return Some((None, message.trim()));
        }
        let (colon, _) = line.match_indices(':').find(|(at, _)| {
            let rest = &line[at + 1..];
            let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
            digits > 0 && rest[digits..].starts_with(": ")
        })?;
        let path = &line[..colon];
        let (number, message) = line[colon + 1..].split_once(": ")?;
        let is_path = ["/", "./", "../"].iter().any(|p| path.starts_with(p));
        (is_path || self.sources.locate(path).is_some())
            .then_some((Some((path, number.parse().ok()?)), message.trim()))
    }

    /// Reads the error that starts at `start`. Returns where to go on.
    fn error(&mut self, lines: &[&str], start: usize) -> usize {
        let runaway = self.runaway.take();
        let Some((printed, first)) = lines.get(start).and_then(|line| self.error_start(line))
        else {
            return start + 1;
        };
        let mut at = start + 1;
        // "==> Fatal error occurred" only says that the errors before it were serious.
        if first.starts_with("==>") {
            return at;
        }
        let mut message = first.to_owned();
        if first.contains(" Error:") {
            while let Some(line) = lines.get(at)
                && !line.trim().is_empty()
                && input_line(line).is_none()
            {
                join(&mut message, without_label(line));
                at += 1;
            }
        }

        let mut context: Option<&str> = None;
        let mut input = None;
        let mut missing_end = false;
        let after_message = at;
        while let Some(line) = lines.get(at) {
            if at - after_message > MAX_CONTEXT {
                // Not the usual shape. Go back, so that nothing else is missed.
                at = after_message;
                break;
            }
            if self.error_start(line).is_some() || line.starts_with("Here is how much") {
                break;
            }
            at += 1;
            if let Some((number, text)) = input_line(line) {
                context = context.or(Some(text));
                // TeX breaks the line where it noticed the problem, and indents the rest to match.
                let width = line.chars().count();
                let rest: String = lines
                    .get(at)
                    .map_or("", |rest| *rest)
                    .chars()
                    .skip(width)
                    .collect();
                input = Some((number, format!("{text}{rest}").trim().to_owned()));
                at += 1;
                // Next comes TeX's advice, up to an empty line.
                while lines.get(at).is_some_and(|line| !line.trim().is_empty()) {
                    at += 1;
                }
                break;
            }
            if line.starts_with("*** (") {
                missing_end = line.contains("no legal \\end");
                break;
            }
            if !line.trim().is_empty() {
                context = context.or(Some(line));
            }
        }

        if message.starts_with("Emergency stop") {
            // TeX gives up because of an earlier error, if there was one.
            if let Some(last) = self.problems.last_mut()
                && last.severity == Severity::Error
                && (!missing_end || last.message.starts_with("File ended"))
            {
                if last.line.is_none()
                    && let Some((path, number)) = printed
                    && last.file == self.sources.locate(path)
                {
                    last.line = Some(number);
                    self.refine_missing_file();
                }
                return at;
            }
            if missing_end {
                message = "\\end{document} is missing.".to_owned();
            }
        }
        if message.starts_with("Undefined control sequence")
            && let Some(command) = context.and_then(last_command)
        {
            message = format!("Undefined control sequence: {command}");
        }

        let located = printed.and_then(|(path, line)| Some((self.sources.locate(path)?, line)));
        let (file, line) = match located {
            Some((file, line)) => (Some(file), Some(line)),
            // The number belongs to a file outside the project.
            None if printed.is_some() => self.place(None),
            None => self.place(input.as_ref().map(|(number, _)| *number)),
        };
        let line = line.or_else(|| {
            let (command, text) = (last_command(&message)?, runaway.as_deref()?);
            self.sources
                .last_line(file.as_deref()?, None, |line| opens(line, command, text))
        });
        self.problems.push(Problem {
            severity: Severity::Error,
            message: tidy(&message),
            source: runaway
                .or(input.map(|(_, text)| text))
                .filter(|text| !text.is_empty()),
            file,
            line,
        });
        self.refine_missing_file();
        at
    }

    /// LaTeX notices a missing package only on the line after the one that asks for it.
    fn refine_missing_file(&mut self) {
        let Some(problem) = self.problems.last_mut() else {
            return;
        };
        let name = problem
            .message
            .strip_prefix("File `")
            .and_then(|rest| rest.split_once("' not found"))
            .map(|(name, _)| name.rsplit_once('.').map_or(name, |(stem, _)| stem));
        if let (Some(name), Some(file), Some(line)) = (name, &problem.file, problem.line) {
            let found = self
                .sources
                .last_line(file, Some(line), |text| text.contains(name));
            problem.line = found.or(problem.line);
        }
    }

    // ------------------------------------------------------------ warnings and layout

    fn warning(&mut self, lines: &[&str], start: usize, first: &str) -> usize {
        let mut message = first.to_owned();
        let mut at = start + 1;
        while let Some(line) = lines.get(at)
            && (line.starts_with(' ') || without_label(line) != *line)
            && !line.trim().is_empty()
            && at - start < MAX_CONTEXT
        {
            join(&mut message, without_label(line));
            at += 1;
        }
        let mut line = None;
        if let Some((text, rest)) = message.rsplit_once(" on input line ")
            && let Ok(number) = rest.trim_end_matches('.').parse()
        {
            line = Some(number);
            message = format!("{text}.");
        }
        let message = tidy(&message);

        // Every document with graphics gets this one, because shell escape is off on purpose.
        if message != "epstopdf: Shell escape feature is not enabled." {
            self.add_here(Severity::Warning, message, line);
        }
        at
    }

    fn layout(&mut self, lines: &[&str], start: usize) -> usize {
        let Some(line) = lines.get(start) else {
            return start + 1;
        };
        let (message, number) = match line.split_once(" at line") {
            Some((message, rest)) => {
                let digits: String = rest
                    .chars()
                    .skip_while(|c| !c.is_ascii_digit())
                    .take_while(char::is_ascii_digit)
                    .collect();
                (message, digits.parse().ok())
            }
            None => (*line, None),
        };
        let message = message.trim_end_matches("[]").trim().to_owned();
        self.add_here(Severity::Layout, message, number);
        // The text of the line follows, in which brackets mean nothing. It ends with "[]".
        let mut at = start;
        while let Some(line) = lines.get(at)
            && !line.trim_end().ends_with("[]")
            && !(at > start && line.trim().is_empty())
            && at - start < 10
        {
            at += 1;
        }
        at + 1
    }
}

fn is_generated(path: &str) -> bool {
    Path::new(path).starts_with(BUILD_DIR)
}

/// Matches `LaTeX Warning: …`, `Package name Warning: …` and similar.
fn warning_text(line: &str) -> Option<&str> {
    let (head, _) = line.split_once(':')?;
    let from_latex = ["LaTeX", "Package ", "Class ", "Module "]
        .iter()
        .any(|start| head.starts_with(start))
        && head.ends_with(" Warning");
    (from_latex || head.starts_with("pdfTeX warning")).then_some(line)
}

/// Splits `l.12 some text`, which is how TeX quotes the line it was reading.
fn input_line(line: &str) -> Option<(u32, &str)> {
    let (number, text) = line.strip_prefix("l.")?.split_once(' ')?;
    Some((number.parse().ok()?, text))
}

/// Drops the `(name)` that packages repeat in front of every further line of a message.
fn without_label(line: &str) -> &str {
    line.strip_prefix('(')
        .and_then(|rest| rest.split_once(')'))
        .filter(|(label, _)| !label.contains(['(', ' ', '/', '.']))
        .map_or(line, |(_, text)| text)
}

fn join(message: &mut String, more: &str) {
    if !message.ends_with(' ') {
        message.push(' ');
    }
    message.push_str(more.trim());
}

/// Shortens the start of a message: the list already shows whether it is an error.
fn tidy(message: &str) -> String {
    let message = message.trim();
    let Some((head, text)) = message.split_once(':') else {
        return message.to_owned();
    };
    let words: Vec<&str> = head.split(' ').collect();
    match words.as_slice() {
        ["LaTeX", .., "Error" | "Warning"] => text.trim().to_owned(),
        ["Package" | "Class" | "Module", name, "Error" | "Warning"] => {
            format!("{name}: {}", text.trim())
        }
        _ => message.to_owned(),
    }
}

/// The last `\command` in a piece of text.
fn last_command(text: &str) -> Option<&str> {
    let command = &text[text.rfind('\\')?..];
    let letters = command[1..]
        .find(|c: char| !c.is_alphabetic() && c != '@')
        .unwrap_or(command.len() - 1);
    let end = if letters > 0 {
        1 + letters
    } else {
        1 + command[1..].chars().next()?.len_utf8()
    };
    Some(&command[..end])
}

/// Whether `line` is where `command` started to swallow `runaway`. TeX changes the spaces.
fn opens(line: &str, command: &str, runaway: &str) -> bool {
    let squeeze = |text: &str| text.split_whitespace().collect::<String>();
    let swallowed = runaway.split("\\par").next().unwrap_or_default();
    let start: String = squeeze(swallowed).chars().take(24).collect();
    !start.is_empty() && squeeze(line).contains(&format!("{command}{start}"))
}

// ---------------------------------------------------------------- bibliography

/// Reads the log of BibTeX or Biber, which both use the ending `.blg`.
fn bibliography_problems(sources: &Sources, log: &str) -> Vec<Problem> {
    let databases: Vec<String> = log
        .lines()
        .filter_map(|line| {
            let name = match line.split_once("Found BibTeX data source '") {
                Some((_, rest)) => rest.strip_suffix('\'')?,
                None => line.strip_prefix("Database file #")?.split_once(": ")?.1,
            };
            sources.locate(name)
        })
        .collect();
    let entries = bibliography_entries(sources, &databases);
    let entry_in = |message: &str| {
        // BibTeX ends with "in knuth". Biber puts names in quotes.
        let last_word = message.rsplit(' ').next();
        let place = message.split('\'').skip(1).step_by(2).chain(last_word);
        place.filter_map(|name| entries.get(name)).next().cloned()
    };
    // LaTeX reports these too, and knows where the citation is.
    let is_repeated = |message: &str| message.starts_with("I didn't find a database entry for");

    let mut problems = Vec::new();
    let mut add = |severity, message: &str, source: Option<String>, place| {
        let (file, line): (Option<String>, Option<u32>) = place;
        problems.push(Problem {
            severity,
            message: format!("Bibliography: {}", message.trim()),
            source,
            file,
            line,
        });
    };
    let lines: Vec<&str> = log.lines().collect();
    for (at, line) in lines.iter().enumerate() {
        if let Some(message) = line.strip_prefix("Warning--") {
            if !is_repeated(message) {
                let place = entry_in(message).unzip();
                add(Severity::Warning, message, None, place);
            }
        } else if let Some((_, message)) = line.split_once("> WARN - ") {
            if !is_repeated(message) {
                let place = entry_in(message).unzip();
                add(Severity::Warning, message, None, place);
            }
        } else if let Some((_, message)) = line.split_once("> ERROR - ") {
            // Biber works on a copy with the same lines, and names that instead.
            let position = message
                .strip_prefix("BibTeX subsystem: ")
                .and_then(|rest| rest.split_once(", line "))
                .and_then(|(_, rest)| rest.split_once(", "))
                .and_then(|(number, text)| Some((number.parse().ok()?, text)));
            let source_before = |at: usize| {
                let read = lines[..at].iter().rev();
                read.filter_map(|line| line.split_once("Found BibTeX data source '"))
                    .find_map(|(_, rest)| sources.locate(rest.strip_suffix('\'')?))
            };
            match position {
                Some((number, text)) => {
                    let file = source_before(at);
                    let line = file.as_ref().map(|_| number);
                    add(Severity::Error, text, None, (file, line));
                }
                None => add(Severity::Error, message, None, (None, None)),
            }
        } else if let Some((message, rest)) = line.split_once("---line ") {
            // A long message pushes the position onto a line of its own.
            let before = at.checked_sub(1).and_then(|at| lines.get(at));
            let message = if message.is_empty() {
                before.copied().unwrap_or_default()
            } else {
                message
            };
            let quoted: Vec<&str> = lines[at + 1..]
                .iter()
                .map_while(|line| line.strip_prefix(" :"))
                .map(str::trim)
                .collect();
            let place = rest.split_once(" of file ").and_then(|(number, name)| {
                let file = sources.locate(name).filter(|path| !is_generated(path))?;
                Some((file, number.parse().ok()?))
            });
            let source = Some(quoted.join(" ")).filter(|text| !text.is_empty());
            add(Severity::Error, message, source, place.unzip());
        }
    }
    problems
}

/// Where each entry of the bibliography starts.
fn bibliography_entries(sources: &Sources, files: &[String]) -> HashMap<String, (String, u32)> {
    let mut entries = HashMap::new();
    for file in files {
        let Ok(text) = read_text(sources.root, file) else {
            continue;
        };
        for (number, line) in (1..).zip(text.content.lines()) {
            let entry = line.trim_start().strip_prefix('@');
            if let Some((_, rest)) = entry.and_then(|entry| entry.split_once(['{', '('])) {
                let key = rest.split([',', ' ']).next().unwrap_or_default();
                entries
                    .entry(key.to_owned())
                    .or_insert_with(|| (file.clone(), number));
            }
        }
    }
    entries
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::fs;

    /// Real logs of the project in `testdata/mistakes`, one for each engine.
    const LOGS: [(&str, &str); 3] = [
        ("pdflatex", include_str!("../testdata/pdflatex.log")),
        ("xelatex", include_str!("../testdata/xelatex.log")),
        ("lualatex", include_str!("../testdata/lualatex.log")),
    ];

    fn project(files: &[(&str, &str)]) -> (tempfile::TempDir, ProjectRoot) {
        let tmp = tempfile::tempdir().unwrap();
        for (path, content) in files {
            let path = tmp.path().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        }
        let root = ProjectRoot::open(tmp.path()).unwrap();
        (tmp, root)
    }

    fn mistakes() -> (tempfile::TempDir, ProjectRoot) {
        project(&[
            ("main.tex", include_str!("../testdata/mistakes/main.tex")),
            (
                "my chapters/first part.tex",
                include_str!("../testdata/mistakes/my chapters/first part.tex"),
            ),
            (
                "my chapters/second.tex",
                include_str!("../testdata/mistakes/my chapters/second.tex"),
            ),
            ("build/main.aux", ""),
            ("build/main.out", ""),
            ("build/my chapters/second.aux", ""),
        ])
    }

    /// `severity file:line message`, which makes failures easy to read.
    fn shown(problems: &[Problem]) -> Vec<String> {
        problems
            .iter()
            .map(|p| {
                let line = p.line.map(|l| l.to_string()).unwrap_or_default();
                let file = p.file.as_deref().unwrap_or("-");
                format!("{:?} {file}:{line} {}", p.severity, p.message)
            })
            .collect()
    }

    fn find(root: &ProjectRoot, log: &str) -> Vec<String> {
        shown(&find_problems(root, "main.tex", log, None))
    }

    #[test]
    fn finds_every_mistake_with_every_engine() {
        let (_tmp, root) = mistakes();
        for (engine, log) in LOGS {
            let found = find(&root, log);
            let errors: Vec<_> = found.iter().filter(|p| p.starts_with("Error")).collect();
            assert_eq!(
                errors,
                [
                    "Error my chapters/first part.tex:3 Missing $ inserted.",
                    "Error main.tex:7 Missing $ inserted.",
                    "Error my chapters/second.tex:3 \\begin{itemize} on input line 2 ended by \\end{enumerate}.",
                    "Error main.tex:8 Undefined control sequence: \\undefinedthing",
                    "Error main.tex:9 Missing $ inserted.",
                    "Error main.tex:10 Environment foo undefined.",
                    "Error main.tex:10 \\begin{document} ended by \\end{foo}.",
                    "Error main.tex:11 Undefined control sequence: \\includegraphics",
                    "Error main.tex:13 Missing $ inserted.",
                ],
                "{engine}"
            );
            for warning in [
                "Warning main.tex:5 Reference `nowhere' on page 1 undefined.",
                "Warning main.tex:5 Citation `ghost' on page 1 undefined.",
                "Warning main.tex:4 hyperref: Token not allowed in a PDF string (Unicode): removing `superscript'.",
            ] {
                assert!(found.iter().any(|p| p == warning), "{engine}: {warning}");
            }
            assert!(!found.iter().any(|p| p.contains("erun")), "{engine}");
            assert_eq!(found.iter().filter(|p| p.starts_with("Layout")).count(), 1);
        }
        // Only the second run knows about labels, and this log is from one.
        assert!(
            find(&root, LOGS[1].1).contains(
                &"Warning my chapters/second.tex:4 Label `d' multiply defined.".to_owned()
            )
        );
    }

    #[test]
    fn quotes_the_text_that_was_being_read() {
        let (_tmp, root) = mistakes();
        let problems = find_problems(&root, "main.tex", LOGS[0].1, None);
        let source = |message: &str| {
            let found = problems.iter().find(|p| p.message.contains(message));
            found.unwrap().source.clone().unwrap()
        };
        assert_eq!(source("\\undefinedthing"), "\\undefinedthing after");
        assert_eq!(source("Environment foo"), "\\begin{foo}\\end{foo}");
    }

    #[test]
    fn a_missing_package_is_reported_where_it_is_asked_for() {
        let (_tmp, root) = project(&[(
            "main.tex",
            "\\documentclass{article}\n\\usepackage{nosuchpkg}\n\\begin{document}x\n",
        )]);
        let log = "(./main.tex\nLaTeX2e <2025-11-01>\n(/usr/share/x/article.cls\n)\n\n\
            ! LaTeX Error: File `nosuchpkg.sty' not found.\n\n\
            Type X to quit or <RETURN> to proceed,\nor enter new name. (Default extension: sty)\n\n\
            Enter file name: \n./main.tex:3: Emergency stop.\n<read *> \n         \n\
            l.3 \\begin\n          {document}x\n\
            *** (cannot \\read from terminal in nonstop modes)\n\n\
            ./main.tex:3:  ==> Fatal error occurred, no output PDF file produced!\n";
        assert_eq!(
            find(&root, log),
            ["Error main.tex:2 File `nosuchpkg.sty' not found."]
        );
    }

    #[test]
    fn an_unclosed_brace_is_found_although_tex_names_no_line() {
        let text = "\\documentclass{article}\n\\begin{document}\n\\textbf{never  closed\n\nnext\n";
        let (_tmp, root) = project(&[("main.tex", text)]);
        let log = "(./main.tex\n)\nRunaway argument?\n\
            {never closed \\par next par \\end {document} \n\
            ! File ended while scanning use of \\textbf .\n<inserted text> \n                \\par \n\
            <*> main.tex\n            \nI suspect you have forgotten a `}', causing me\n\n\
            ! Emergency stop.\n<*> main.tex\n            \n*** (job aborted, no legal \\end found)\n";
        assert_eq!(
            find(&root, log),
            ["Error main.tex:3 File ended while scanning use of \\textbf ."]
        );
        let log = "(./main.tex\n)\n! Emergency stop.\n<*> main.tex\n            \n\
            *** (job aborted, no legal \\end found)\n";
        assert_eq!(
            find(&root, log),
            ["Error main.tex: \\end{document} is missing."]
        );
    }

    #[test]
    fn joins_messages_that_span_lines() {
        let (_tmp, root) = project(&[("main.tex", "")]);
        let log = "(./main.tex\nPackage epstopdf Warning: Shell escape feature is not enabled.\n\n\
            LaTeX Font Warning: Font shape `OT1/zzz/m/n' undefined\n\
            (Font)              using `OT1/cmr/m/n' instead on input line 3.\n\n\n\
            Package demo Warning: First line\n(demo)                second line on input line 4.\n\n\n\
            ./main.tex:5: Package demo Error: Bad thing\n(demo)                more.\n\n\
            See the demo package documentation for explanation.\nType  H <return>  for help.\n\
            \x20...                                              \n\nl.5 \\oops{x}\n             \nHelp\n\n";
        assert_eq!(
            find(&root, log),
            [
                "Error main.tex:5 demo: Bad thing more.",
                "Warning main.tex:3 Font shape `OT1/zzz/m/n' undefined using `OT1/cmr/m/n' instead.",
                "Warning main.tex:4 demo: First line second line.",
            ]
        );
    }

    #[test]
    fn keeps_track_of_the_file_being_read() {
        let (_tmp, root) = project(&[
            ("thesis/main.tex", ""),
            ("thesis/a (old).tex", ""),
            ("shared/b.tex", ""),
            ("build/main.aux", ""),
        ]);
        let warn = |n| format!("LaTeX Warning: W{n} on input line {n}.\n\n");
        let log = [
            "(./main.tex (/usr/share/pkg.sty (note) \n".to_owned(),
            warn(1),
            ") (../build/main.aux\n".to_owned(),
            warn(2),
            ") (./a (old).tex\n".to_owned(),
            warn(3),
            "[1{/var/x.map}])\n".to_owned(),
            warn(4),
            "(../shared/b.tex\n".to_owned(),
            // The brackets in the text of a too wide line don't count.
            "Overfull \\hbox (9.0pt too wide) in paragraph at lines 7--8\n[]\\OT1/cmr :-) )) \n []\n\n"
                .to_owned(),
            warn(5),
            ") (../../outside.tex\n".to_owned(),
            warn(6),
        ]
        .concat();
        let found = shown(&find_problems(&root, "thesis/main.tex", &log, None));
        assert_eq!(
            found,
            [
                "Warning thesis/main.tex: W1.",
                "Warning thesis/main.tex: W2.",
                "Warning thesis/a (old).tex:3 W3.",
                "Warning thesis/main.tex:4 W4.",
                "Warning shared/b.tex:5 W5.",
                "Warning thesis/main.tex: W6.",
                "Layout shared/b.tex:7 Overfull \\hbox (9.0pt too wide) in paragraph",
            ]
        );
    }

    #[test]
    fn errors_inside_a_package_lead_back_to_the_project() {
        let (_tmp, root) = project(&[("main.tex", "")]);
        let log = "(./main.tex (/usr/share/pkg.sty\n\
            /usr/share/pkg.sty:120: Undefined control sequence.\n\\pkg@init ->\\pkg@gone \n\
            \x20                    {x}\nl.120 \\pkg@init\n               \nAdvice\n\n";
        assert_eq!(
            find(&root, log),
            ["Error main.tex: Undefined control sequence: \\pkg@gone"]
        );
    }

    #[test]
    fn hostile_or_broken_logs_are_harmless() {
        let (_tmp, root) = project(&[("main.tex", "")]);
        for log in [
            "",
            ")))((((",
            "!",
            "l.",
            "./main.tex:99999999999: x",
            "Overfull \\hbox",
            "(\"",
            "(\"./é",
            "Runaway argument?",
            "! Undefined control sequence.\nl.1 \\",
            "! Undefined control sequence.\nl.1 é\\é",
        ] {
            find(&root, log);
            shown(&find_problems(&root, "main.tex", log, Some(log)));
        }
        // A log can't be used to find out about files elsewhere.
        let found = find_problems(&root, "main.tex", "/etc/passwd:1: secret\n", None);
        assert_eq!(found[0].file.as_deref(), Some("main.tex"));
        assert_eq!(found[0].line, None);
    }

    #[test]
    fn reads_bibtex_logs() {
        let (_tmp, root) = project(&[
            ("thesis/main.tex", ""),
            (
                "thesis/refs.bib",
                "@book{knuth,title={T}}\n\n@book{broken title={x}}\n",
            ),
        ]);
        let log = "The top-level auxiliary file: main.aux\nDatabase file #1: refs.bib\n\
            I was expecting a `,' or a `}'---line 3 of file refs.bib\n : @book{broken \n\
            \x20:              title={x}}\nI'm skipping whatever remains of this entry\n\
            I couldn't open style file nope.bst\n---line 4 of file main.aux\n : \\bibstyle{nope\n\
            Warning--I didn't find a database entry for \"ghost\"\nWarning--empty publisher in knuth\n";
        assert_eq!(
            shown(&find_problems(&root, "thesis/main.tex", "", Some(log))),
            [
                "Error thesis/refs.bib:3 Bibliography: I was expecting a `,' or a `}'",
                "Error -: Bibliography: I couldn't open style file nope.bst",
                "Warning thesis/refs.bib:1 Bibliography: empty publisher in knuth",
            ]
        );
    }

    #[test]
    fn reads_biber_logs() {
        let (_tmp, root) = project(&[
            ("main.tex", ""),
            ("refs.bib", "\n@book{knuth,title={T}}\n@book{b\n"),
        ]);
        let log = "[106] bibtex.pm:1519> INFO - Found BibTeX data source 'refs.bib'\n\
            [108] Utils.pm:468> ERROR - BibTeX subsystem: /tmp/biber_tmp_NLOM/8f_348767.utf8, line 3, \
            syntax error: found \"@book\", expected end of entry\n\
            [133] Biber.pm:132> WARN - legacy year field 'abc' in entry 'knuth' is not an integer\n\
            [133] Biber.pm:132> WARN - I didn't find a database entry for 'zz' (section 0)\n";
        assert_eq!(
            shown(&find_problems(&root, "main.tex", "", Some(log))),
            [
                "Error refs.bib:3 Bibliography: syntax error: found \"@book\", expected end of entry",
                "Warning refs.bib:2 Bibliography: legacy year field 'abc' in entry 'knuth' is not an integer",
            ]
        );
    }
}
