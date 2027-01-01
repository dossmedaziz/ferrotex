//! New projects: a folder with a `main.tex` made from a template.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use crate::error::{AppError, Result};
use crate::files::replace_file;
use crate::paths::validate_name;

/// Stands for the project's name in the templates.
const TITLE: &str = "PROJECT-TITLE";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Template {
    Blank,
    Article,
    Report,
    Beamer,
}

impl Template {
    fn text(self) -> &'static str {
        match self {
            Self::Blank => include_str!("../templates/blank.tex"),
            Self::Article => include_str!("../templates/article.tex"),
            Self::Report => include_str!("../templates/report.tex"),
            Self::Beamer => include_str!("../templates/beamer.tex"),
        }
    }
}

/// Creates the folder `name` in `location` with a `main.tex`. An existing folder is never used,
/// not even an empty one. Returns the new folder.
pub fn create_project(location: &Path, name: &str, template: Template) -> Result<PathBuf> {
    let name = name.trim();
    validate_name(name)?;
    let folder = location.join(name);
    fs::create_dir(&folder).map_err(|e| match e.kind() {
        ErrorKind::AlreadyExists => AppError::AlreadyExists(name.to_owned()),
        ErrorKind::NotFound => AppError::NotFound(location.display().to_string()),
        _ => AppError::io(format!("create {}", folder.display()), e),
    })?;
    let text = template.text().replace(TITLE, &escape(name));
    if let Err(e) = replace_file(&folder.join("main.tex"), text.as_bytes(), None) {
        // Leave nothing half-made behind. This only removes the folder while it is empty.
        let _ = fs::remove_dir(&folder);
        return Err(AppError::io("create main.tex", e));
    }
    Ok(folder)
}

/// Makes a name safe to use as text in LaTeX.
fn escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '#' | '$' | '%' | '&' | '_' | '{' | '}' => {
                escaped.push('\\');
                escaped.push(c);
            }
            '\\' => escaped.push_str("\\textbackslash{}"),
            '~' => escaped.push_str("\\textasciitilde{}"),
            '^' => escaped.push_str("\\textasciicircum{}"),
            _ => escaped.push(c),
        }
    }
    escaped
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::compile::{Compiler, Job, Outcome};
    use crate::paths::ProjectRoot;
    use crate::project::{Engine, main_file_candidates};
    use std::process::Command;

    #[test]
    fn creates_a_folder_with_a_main_file() {
        let tmp = tempfile::tempdir().unwrap();
        let folder = create_project(tmp.path(), " R&D_50% ", Template::Article).unwrap();
        assert_eq!(folder, tmp.path().join("R&D_50%"));
        let text = fs::read_to_string(folder.join("main.tex")).unwrap();
        assert!(text.contains("\\title{R\\&D\\_50\\%}"));
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 1);
        let root = ProjectRoot::open(&folder).unwrap();
        assert_eq!(main_file_candidates(&root).unwrap(), ["main.tex"]);
    }

    #[test]
    fn never_touches_existing_folders_or_leaves_the_location() {
        let tmp = tempfile::tempdir().unwrap();
        fs::create_dir(tmp.path().join("old")).unwrap();
        assert!(matches!(
            create_project(tmp.path(), "old", Template::Blank),
            Err(AppError::AlreadyExists(_))
        ));
        assert_eq!(fs::read_dir(tmp.path().join("old")).unwrap().count(), 0);
        for name in ["", "  ", "..", "a/b", "/tmp/x"] {
            assert!(matches!(
                create_project(tmp.path(), name, Template::Blank),
                Err(AppError::InvalidName(_))
            ));
        }
        assert!(matches!(
            create_project(&tmp.path().join("gone"), "x", Template::Blank),
            Err(AppError::NotFound(_))
        ));
        assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 1);
    }

    fn compiles_cleanly(engine: Engine) {
        // With XeLaTeX, hyperref needs a font from texlive-fonts-recommended.
        let has_fonts = Command::new("kpsewhich")
            .arg("pzdr.tfm")
            .output()
            .is_ok_and(|found| found.status.success());
        let templates = [
            Template::Blank,
            Template::Article,
            Template::Report,
            Template::Beamer,
        ];
        for template in templates {
            if engine == Engine::Xelatex && template != Template::Blank && !has_fonts {
                eprintln!("skipped: the recommended LaTeX fonts are not installed");
                continue;
            }
            let tmp = tempfile::tempdir().unwrap();
            let folder = create_project(tmp.path(), "R&D #1 ~50%^ a_b", template).unwrap();
            let root = ProjectRoot::open(&folder).unwrap();
            let job = Job {
                main_file: "main.tex".into(),
                engine,
                shell_escape: false,
            };
            let result = Compiler::default().run(&root, &job).unwrap();
            match result.outcome {
                Outcome::Succeeded => {
                    assert!(
                        result.problems.is_empty(),
                        "{template:?}: {:?}",
                        result.problems
                    );
                }
                Outcome::MissingTools { .. } => eprintln!("skipped: LaTeX is not installed"),
                other => panic!("{template:?} with {engine:?}: {other:?}"),
            }
        }
    }

    // One test per engine, so that they run side by side.
    #[test]
    fn templates_compile_with_pdflatex() {
        compiles_cleanly(Engine::Pdflatex);
    }

    #[test]
    fn templates_compile_with_xelatex() {
        compiles_cleanly(Engine::Xelatex);
    }

    #[test]
    fn templates_compile_with_lualatex() {
        compiles_cleanly(Engine::Lualatex);
    }
}
