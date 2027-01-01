//! What the app knows about one project: its main file and how to compile it. This is kept in
//! the app's config folder, so nothing is added to the project itself.

use std::fs::{self, File};
use std::io::{self, ErrorKind, Read};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{AppError, Result};
use crate::files::{Entry, EntryKind, list_tree, replace_file};
use crate::paths::ProjectRoot;
use crate::settings::CONFIG_FOLDER;

/// A `\documentclass` further into a file than this is not looked for.
const SCAN_LIMIT: u64 = 1024 * 1024;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Engine {
    #[default]
    Pdflatex,
    Xelatex,
    Lualatex,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ProjectConfig {
    /// Only for people reading the file; the file name is derived from the same path.
    folder: String,
    /// The document that was compiled or chosen last, or `None` to use the only candidate.
    pub main_file: Option<String>,
    pub engine: Engine,
    /// Lets documents run programs. Off unless the user accepts the risk for this project.
    pub shell_escape: bool,
}

/// The open tabs, by their paths in the project.
#[derive(Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Session {
    pub tabs: Vec<String>,
    pub active: Option<String>,
}

/// What a file in the store is for. This becomes part of its name.
const CONFIG: &str = "";
const SESSION: &str = ".tabs";

#[derive(Debug)]
pub struct ProjectStore {
    folder: PathBuf,
}

impl ProjectStore {
    pub fn new(config_dir: &Path) -> Self {
        Self {
            folder: config_dir.join(CONFIG_FOLDER).join("projects"),
        }
    }

    fn file(&self, root: &ProjectRoot, kind: &str) -> PathBuf {
        use std::os::unix::ffi::OsStrExt;
        let hash = blake3::hash(root.path().as_os_str().as_bytes()).to_hex();
        self.folder.join(format!("{}{kind}.json", &hash[..24]))
    }

    /// Loads what was saved for a project. A damaged file counts as no choices made, which is
    /// also the safe answer for shell escape.
    pub fn load(&self, root: &ProjectRoot) -> Result<ProjectConfig> {
        match fs::read(self.file(root, CONFIG)) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes).unwrap_or_default()),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(ProjectConfig::default()),
            Err(e) => Err(AppError::io("read the settings of this project", e)),
        }
    }

    pub fn save(&self, root: &ProjectRoot, config: &ProjectConfig) -> Result<()> {
        let failed = |e| AppError::io("save the settings of this project", e);
        let config = ProjectConfig {
            folder: root.path().display().to_string(),
            ..config.clone()
        };
        self.write(root, CONFIG, &config).map_err(failed)
    }

    /// The tabs that were open when the project was last used, without files that are gone.
    pub fn load_session(&self, root: &ProjectRoot) -> Session {
        let mut session: Session = fs::read(self.file(root, SESSION))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        session
            .tabs
            .retain(|tab| root.resolve_existing(tab).is_ok());
        session.active = session.active.filter(|path| session.tabs.contains(path));
        session
    }

    pub fn save_session(&self, root: &ProjectRoot, session: &Session) -> Result<()> {
        self.write(root, SESSION, session)
            .map_err(|e| AppError::io("remember the open tabs of this project", e))
    }

    fn write(&self, root: &ProjectRoot, kind: &str, value: &impl Serialize) -> io::Result<()> {
        fs::create_dir_all(&self.folder)?;
        let json = serde_json::to_vec_pretty(value)?;
        replace_file(&self.file(root, kind), &json, None)
    }
}

/// Lists the files that could be the main file, in the order of the file tree.
pub fn main_file_candidates(root: &ProjectRoot) -> Result<Vec<String>> {
    let mut documents = Vec::new();
    let mut fragments = Vec::new();
    scan(
        root,
        &list_tree(root)?.entries,
        &mut documents,
        &mut fragments,
    );
    // Files that are normally pulled into another document only count when there is no other.
    Ok(if documents.is_empty() {
        fragments
    } else {
        documents
    })
}

fn scan(
    root: &ProjectRoot,
    entries: &[Entry],
    documents: &mut Vec<String>,
    fragments: &mut Vec<String>,
) {
    for entry in entries.iter().filter(|e| !e.is_build) {
        match entry.kind {
            EntryKind::Folder => scan(root, &entry.children, documents, fragments),
            EntryKind::File if is_tex(&entry.name) => {
                let Some(class) = read_start(root, &entry.path)
                    .as_deref()
                    .and_then(document_class)
                else {
                    continue;
                };
                if class == "subfiles" || class == "standalone" {
                    fragments.push(entry.path.clone());
                } else {
                    documents.push(entry.path.clone());
                }
            }
            _ => {}
        }
    }
}

pub fn is_tex(name: &str) -> bool {
    let lower = name.to_lowercase();
    lower.ends_with(".tex") || lower.ends_with(".ltx")
}

/// Files that can't be read are simply not candidates.
fn read_start(root: &ProjectRoot, relative: &str) -> Option<String> {
    let path = root.resolve_existing(relative).ok()?;
    let mut bytes = Vec::new();
    File::open(path)
        .ok()?
        .take(SCAN_LIMIT)
        .read_to_end(&mut bytes)
        .ok()?;
    // Old files may not be UTF-8, but the commands we look for are plain ASCII.
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// Finds the class named by the first `\documentclass` that isn't commented out. An empty
/// string means the command is there but the class name couldn't be made out.
fn document_class(text: &str) -> Option<String> {
    let code: String = text
        .lines()
        .map(|line| format!("{}\n", without_comment(line)))
        .collect();
    let mut rest = code.as_str();
    loop {
        let at = rest.find("\\documentclass")?;
        let line_start = rest[..at].rfind('\n').map_or(0, |i| i + 1);
        let after = &rest[at + "\\documentclass".len()..];
        // Skips \documentclassfoo, and mentions such as \verb|\documentclass|.
        if rest[line_start..at].trim().is_empty()
            && after.starts_with(|c: char| c == '[' || c == '{' || c.is_whitespace())
        {
            return Some(class_name(after).unwrap_or_default());
        }
        rest = after;
    }
}

fn class_name(after: &str) -> Option<String> {
    let mut rest = after.trim_start();
    if rest.starts_with('[') {
        let mut depth = 0i32;
        let end = rest.char_indices().find(|(_, c)| {
            match c {
                '{' => depth += 1,
                '}' => depth -= 1,
                _ => {}
            }
            *c == ']' && depth == 0
        })?;
        rest = rest[end.0 + 1..].trim_start();
    }
    let (name, _) = rest.strip_prefix('{')?.split_once('}')?;
    Some(name.trim().to_owned())
}

pub fn without_comment(line: &str) -> &str {
    let mut escaped = false;
    for (index, c) in line.char_indices() {
        if c == '%' && !escaped {
            return &line[..index];
        }
        escaped = c == '\\' && !escaped;
    }
    line
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn candidates(files: &[(&str, &str)]) -> Vec<String> {
        let tmp = tempfile::tempdir().unwrap();
        for (path, content) in files {
            let path = tmp.path().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        }
        main_file_candidates(&ProjectRoot::open(tmp.path()).unwrap()).unwrap()
    }

    #[test]
    fn finds_the_only_main_file() {
        assert_eq!(
            candidates(&[
                ("thesis.tex", "% My thesis\n\\documentclass[12pt]{report}\n"),
                ("chapters/one.tex", "\\chapter{One}"),
                ("style.sty", "\\documentclass{article}"),
            ]),
            ["thesis.tex"]
        );
    }

    #[test]
    fn reports_every_candidate_and_ignores_build_output() {
        let doc = "\\documentclass{article}";
        assert_eq!(
            candidates(&[
                ("b.tex", doc),
                ("a.tex", doc),
                ("talk/slides.tex", "\\documentclass{beamer}"),
                ("build/copy.tex", doc),
            ]),
            ["talk/slides.tex", "a.tex", "b.tex"]
        );
        assert!(candidates(&[("notes.tex", "no class here")]).is_empty());
    }

    #[test]
    fn comments_and_mentions_do_not_count() {
        assert_eq!(document_class("% \\documentclass{article}"), None);
        assert_eq!(document_class("50\\% % \\documentclass{article}"), None);
        assert_eq!(document_class("Use \\verb|\\documentclass| first."), None);
        assert_eq!(document_class("\\documentclassic{x}"), None);
        // An escaped backslash before % starts a comment after all.
        assert_eq!(document_class("\\\\% \\documentclass{article}"), None);
        assert_eq!(
            document_class("%\\documentclass{a}\n  \\documentclass{b}").as_deref(),
            Some("b")
        );
    }

    #[test]
    fn class_options_may_span_lines_and_contain_brackets() {
        let text = "\\documentclass[%\n  a4paper, % paper\n  opt={[x]},\n]\n{scrbook}";
        assert_eq!(document_class(text).as_deref(), Some("scrbook"));
        assert_eq!(document_class("\\documentclass\n{x}").as_deref(), Some("x"));
    }

    #[test]
    fn subfiles_and_standalone_figures_only_count_alone() {
        let sub = ("part.tex", "\\documentclass[main.tex]{subfiles}");
        let figure = ("fig.tex", "\\documentclass[tikz]{standalone}");
        let main = ("main.tex", "\\documentclass{book}");
        assert_eq!(candidates(&[sub, figure, main]), ["main.tex"]);
        assert_eq!(candidates(&[figure]), ["fig.tex"]);
    }

    #[test]
    fn old_encodings_are_still_detected() {
        let tmp = tempfile::tempdir().unwrap();
        let bytes = b"% caf\xe9\n\\documentclass{article}\n";
        fs::write(tmp.path().join("old.tex"), bytes).unwrap();
        let root = ProjectRoot::open(tmp.path()).unwrap();
        assert_eq!(main_file_candidates(&root).unwrap(), ["old.tex"]);
    }

    #[test]
    fn choices_are_kept_per_project_and_outside_it() {
        let tmp = tempfile::tempdir().unwrap();
        for name in ["one", "two"] {
            fs::create_dir(tmp.path().join(name)).unwrap();
        }
        let one = ProjectRoot::open(&tmp.path().join("one")).unwrap();
        let two = ProjectRoot::open(&tmp.path().join("two")).unwrap();
        let store = ProjectStore::new(&tmp.path().join("config"));
        let config = ProjectConfig {
            main_file: Some("a.tex".into()),
            engine: Engine::Xelatex,
            shell_escape: true,
            ..ProjectConfig::default()
        };
        store.save(&one, &config).unwrap();
        let loaded = store.load(&one).unwrap();
        assert_eq!(loaded.main_file, config.main_file);
        assert_eq!(loaded.engine, Engine::Xelatex);
        assert_eq!(store.load(&two).unwrap(), ProjectConfig::default());
        assert_eq!(fs::read_dir(one.path()).unwrap().count(), 0);

        fs::write(store.file(&one, CONFIG), "{broken").unwrap();
        assert!(!store.load(&one).unwrap().shell_escape);
    }

    #[test]
    fn open_tabs_are_remembered_unless_the_file_is_gone() {
        let tmp = tempfile::tempdir().unwrap();
        let folder = tmp.path().join("proj");
        fs::create_dir(&folder).unwrap();
        for name in ["a.tex", "b.tex"] {
            fs::write(folder.join(name), "").unwrap();
        }
        let root = ProjectRoot::open(&folder).unwrap();
        let store = ProjectStore::new(&tmp.path().join("config"));
        assert_eq!(store.load_session(&root), Session::default());

        let paths = ["b.tex", "a.tex", "../secret"].map(String::from).to_vec();
        let session = Session {
            tabs: paths,
            active: Some("a.tex".into()),
        };
        store.save_session(&root, &session).unwrap();
        let loaded = store.load_session(&root);
        assert_eq!(loaded.tabs, ["b.tex", "a.tex"]);
        assert_eq!(loaded.active.as_deref(), Some("a.tex"));
        // Tabs and choices are kept apart.
        assert_eq!(store.load(&root).unwrap(), ProjectConfig::default());

        fs::remove_file(folder.join("a.tex")).unwrap();
        let loaded = store.load_session(&root);
        assert_eq!((loaded.tabs.len(), loaded.active), (1, None));
    }
}
