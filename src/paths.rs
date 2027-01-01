//! Path safety. Every project file operation resolves its path through [`ProjectRoot`],
//! which refuses anything that would end up outside the open project folder.

use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

use crate::error::{AppError, Result};

/// The canonical path of the open project folder.
#[derive(Debug, Clone)]
pub struct ProjectRoot(PathBuf);

impl ProjectRoot {
    pub fn open(folder: &Path) -> Result<Self> {
        let canonical = folder
            .canonicalize()
            .map_err(|e| AppError::io(format!("open {}", folder.display()), e))?;
        if !canonical.is_dir() {
            return Err(AppError::UnsuitableFolder(format!(
                "{} is not a folder.",
                folder.display()
            )));
        }
        Ok(Self(canonical))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    /// Resolves an existing file or folder, following symlinks, and checks that the real
    /// location is still inside the project.
    pub fn resolve_existing(&self, relative: &str) -> Result<PathBuf> {
        let joined = self.0.join(checked_relative(relative)?);
        let real = joined
            .canonicalize()
            .map_err(|e| not_found_or_io(relative, e))?;
        self.ensure_inside(real, relative)
    }

    /// Resolves the location of a directory entry itself. Symlinks in the parent folders are
    /// followed and checked, but the final component is not followed: renaming or deleting a
    /// symlink must affect the link, never its target.
    pub fn resolve_entry(&self, relative: &str) -> Result<PathBuf> {
        let checked = checked_relative(relative)?;
        let name = checked
            .file_name()
            .ok_or_else(|| AppError::InvalidPath(relative.to_owned()))?;
        let parent = checked.parent().unwrap_or(Path::new(""));
        let real_parent = self
            .0
            .join(parent)
            .canonicalize()
            .map_err(|e| not_found_or_io(relative, e))?;
        Ok(self.ensure_inside(real_parent, relative)?.join(name))
    }

    /// Resolves the location for a new entry called `name` in the folder `parent`, where an
    /// empty `parent` means the project folder itself.
    pub fn resolve_new(&self, parent: &str, name: &str) -> Result<PathBuf> {
        validate_name(name)?;
        let folder = if parent.is_empty() {
            self.0.clone()
        } else {
            self.resolve_existing(parent)?
        };
        Ok(folder.join(name))
    }

    fn ensure_inside(&self, real: PathBuf, shown: &str) -> Result<PathBuf> {
        // `Path::starts_with` compares whole components, so /proj-other is not inside /proj.
        if real.starts_with(&self.0) {
            Ok(real)
        } else {
            Err(AppError::OutsideProject(shown.to_owned()))
        }
    }
}

/// Accepts only plain relative paths: no absolute paths, `.`, `..`, or NUL bytes.
fn checked_relative(relative: &str) -> Result<&Path> {
    let path = Path::new(relative);
    let plain = path.components().all(|c| matches!(c, Component::Normal(_)));
    if relative.is_empty() || relative.contains('\0') {
        return Err(AppError::InvalidPath(relative.replace('\0', "\\0")));
    }
    if !plain {
        return Err(AppError::OutsideProject(relative.to_owned()));
    }
    Ok(path)
}

/// Checks a single file or folder name typed by the user.
pub fn validate_name(name: &str) -> Result<()> {
    if name.trim().is_empty() {
        return Err(AppError::InvalidName("Enter a name."));
    }
    if name == "." || name == ".." || name.contains('/') {
        return Err(AppError::InvalidName(
            "A name can't contain “/” or be “.” or “..”.",
        ));
    }
    if name.chars().any(char::is_control) {
        return Err(AppError::InvalidName(
            "A name can't contain control characters.",
        ));
    }
    if name.len() > 255 {
        return Err(AppError::InvalidName("That name is too long."));
    }
    Ok(())
}

pub fn not_found_or_io(shown: &str, error: std::io::Error) -> AppError {
    match error.kind() {
        ErrorKind::NotFound | ErrorKind::NotADirectory => AppError::NotFound(shown.to_owned()),
        _ => AppError::io(format!("access “{shown}”"), error),
    }
}

/// The last part of a relative path.
pub fn base_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// The folder a relative path is in, or nothing for the project itself.
pub fn parent_of(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(parent, _)| parent)
}

/// The part of a name after its last dot, in lower case.
pub fn extension(path: &str) -> String {
    match base_name(path).rsplit_once('.') {
        Some((name, extension)) if !name.is_empty() => extension.to_lowercase(),
        _ => String::new(),
    }
}

pub fn is_within(path: &str, folder: &str) -> bool {
    path.strip_prefix(folder)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// Where `path` ends up after `from` (the file itself or a parent folder) became `to`.
pub fn moved(path: &str, from: &str, to: &str) -> String {
    match path.strip_prefix(from) {
        Some(rest) if is_within(path, from) => format!("{to}{rest}"),
        _ => path.to_owned(),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::symlink;

    /// `<tmp>/proj` is the project; `<tmp>/secret` and `<tmp>/proj-other` are outside it.
    fn setup() -> (tempfile::TempDir, ProjectRoot) {
        let tmp = tempfile::tempdir().unwrap();
        for dir in ["proj/chapters", "secret", "proj-other"] {
            fs::create_dir_all(tmp.path().join(dir)).unwrap();
        }
        fs::write(tmp.path().join("proj/main.tex"), "main").unwrap();
        fs::write(tmp.path().join("proj/chapters/one.tex"), "one").unwrap();
        fs::write(tmp.path().join("secret/key"), "secret").unwrap();
        fs::write(tmp.path().join("proj-other/x.tex"), "x").unwrap();
        let root = ProjectRoot::open(&tmp.path().join("proj")).unwrap();
        (tmp, root)
    }

    fn is_outside<T: std::fmt::Debug>(result: Result<T>) -> bool {
        matches!(result, Err(AppError::OutsideProject(_)))
    }

    #[test]
    fn resolves_files_inside_the_project() {
        let (_tmp, root) = setup();
        let path = root.resolve_existing("chapters/one.tex").unwrap();
        assert_eq!(path, root.path().join("chapters/one.tex"));
        assert!(root.resolve_entry("not-there-yet.tex").is_ok());
    }

    #[test]
    fn rejects_traversal_and_absolute_paths() {
        let (_tmp, root) = setup();
        for bad in [
            "../secret/key",
            "chapters/../../secret/key",
            "chapters/..",
            "..",
            ".",
            "./main.tex",
            "/etc/passwd",
            "../proj-other/x.tex",
        ] {
            assert!(is_outside(root.resolve_existing(bad)), "existing {bad}");
            assert!(is_outside(root.resolve_entry(bad)), "entry {bad}");
        }
    }

    #[test]
    fn rejects_empty_and_nul_paths() {
        let (_tmp, root) = setup();
        for bad in ["", "main.tex\0.png"] {
            assert!(matches!(
                root.resolve_existing(bad),
                Err(AppError::InvalidPath(_))
            ));
            assert!(matches!(
                root.resolve_entry(bad),
                Err(AppError::InvalidPath(_))
            ));
        }
    }

    #[test]
    fn rejects_symlinks_that_escape() {
        let (tmp, root) = setup();
        symlink(tmp.path().join("secret"), root.path().join("dir-link")).unwrap();
        symlink("../secret/key", root.path().join("file-link")).unwrap();
        symlink(tmp.path().join("proj-other"), root.path().join("sibling")).unwrap();

        assert!(is_outside(root.resolve_existing("file-link")));
        assert!(is_outside(root.resolve_existing("dir-link/key")));
        assert!(is_outside(root.resolve_existing("sibling/x.tex")));
        assert!(is_outside(root.resolve_entry("dir-link/key")));
        assert!(is_outside(root.resolve_new("dir-link", "new.tex")));
        // A chain of links is judged by where it finally ends up.
        symlink("file-link", root.path().join("chain")).unwrap();
        assert!(is_outside(root.resolve_existing("chain")));
    }

    #[test]
    fn allows_symlinks_that_stay_inside() {
        let (_tmp, root) = setup();
        symlink("chapters/one.tex", root.path().join("alias.tex")).unwrap();
        assert_eq!(
            root.resolve_existing("alias.tex").unwrap(),
            root.path().join("chapters/one.tex")
        );
    }

    #[test]
    fn entry_resolution_does_not_follow_the_final_link() {
        let (tmp, root) = setup();
        let link = root.path().join("dir-link");
        symlink(tmp.path().join("secret"), &link).unwrap();
        assert_eq!(root.resolve_entry("dir-link").unwrap(), link);
    }

    #[test]
    fn the_project_may_itself_be_opened_through_a_symlink() {
        let (tmp, _root) = setup();
        symlink(tmp.path().join("proj"), tmp.path().join("shortcut")).unwrap();
        let root = ProjectRoot::open(&tmp.path().join("shortcut")).unwrap();
        assert!(root.resolve_existing("main.tex").is_ok());
    }

    #[test]
    fn validates_new_names() {
        let (_tmp, root) = setup();
        for bad in ["", "  ", ".", "..", "a/b", "../x", "/abs", "a\0b", "a\nb"] {
            assert!(
                matches!(root.resolve_new("", bad), Err(AppError::InvalidName(_))),
                "{bad:?}"
            );
        }
        assert!(root.resolve_new("", &"x".repeat(256)).is_err());
        for good in [
            "a.tex",
            "my file (1).tex",
            ".latexmkrc",
            "Übung.tex",
            "a..b",
        ] {
            assert!(root.resolve_new("chapters", good).is_ok(), "{good:?}");
        }
    }

    #[test]
    fn follows_renamed_files_and_folders() {
        assert_eq!(moved("a/b.tex", "a", "c"), "c/b.tex");
        assert_eq!(moved("a/b.tex", "a/b.tex", "a/x.tex"), "a/x.tex");
        assert_eq!(moved("ab/c.tex", "a", "z"), "ab/c.tex");
        assert_eq!(parent_of("a/b/c"), "a/b");
        assert_eq!(parent_of("c"), "");
        assert_eq!(extension("a.b/Name.TeX"), "tex");
        assert_eq!(extension("a/.hidden"), "");
    }
}
