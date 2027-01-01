//! Reading, writing and organising the files of a project.

use std::fs::{self, File, OpenOptions, Permissions};
use std::io::{ErrorKind, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use gtk::gio;
use gtk::gio::prelude::FileExt;

use crate::error::{AppError, Result};
use crate::paths::{ProjectRoot, not_found_or_io, validate_name};
use crate::snap;

const MAX_TEXT_MB: u64 = 20;
const MAX_IMAGE_MB: u64 = 50;
const MAX_PDF_MB: u64 = 500;
const MAX_ENTRIES: usize = 20_000;
const MAX_DEPTH: usize = 40;

/// Prefix of the temporary files used for atomic writes. They are never shown.
pub const TEMP_PREFIX: &str = concat!(".", env!("CARGO_PKG_NAME"), "-tmp-");
/// Folder at the top of the project that receives all compiler output.
pub const BUILD_DIR: &str = "build";

const BUILD_SUFFIXES: &[&str] = &[
    ".acn",
    ".acr",
    ".alg",
    ".aux",
    ".bbl",
    ".bcf",
    ".blg",
    ".dvi",
    ".fdb_latexmk",
    ".fls",
    ".glg",
    ".glo",
    ".gls",
    ".idx",
    ".ilg",
    ".ind",
    ".loa",
    ".lof",
    ".log",
    ".lol",
    ".lot",
    ".nav",
    ".out",
    ".run.xml",
    ".snm",
    ".synctex",
    ".synctex(busy)",
    ".synctex.gz",
    ".thm",
    ".toc",
    ".vrb",
    ".xdv",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    Folder,
    File,
    /// Listed but not usable: a link that leaves the project or is broken, an unreadable
    /// folder, a device, or a name that isn't valid UTF-8.
    Blocked,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    /// Path relative to the project folder, with `/` separators.
    pub path: String,
    pub kind: EntryKind,
    /// LaTeX compiler output, hidden by default.
    pub is_build: bool,
    pub children: Vec<Entry>,
}

#[derive(Debug)]
pub struct Tree {
    pub entries: Vec<Entry>,
    /// True when the folder is too large to list completely.
    pub truncated: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineEnding {
    Lf,
    Crlf,
    Cr,
}

#[derive(Debug)]
pub struct TextFile {
    /// Text with `\n` line endings, whatever the file uses on disk.
    pub content: String,
    pub line_ending: LineEnding,
    /// Fingerprint of the bytes on disk, used to detect outside changes before saving.
    pub version: String,
}

pub fn list_tree(root: &ProjectRoot) -> Result<Tree> {
    let mut walker = Walker {
        root: root.path(),
        ancestors: vec![root.path().to_path_buf()],
        count: 0,
        truncated: false,
    };
    let entries = walker
        .list(root.path(), "")
        .map_err(|e| AppError::io("read the project folder", e))?;
    Ok(Tree {
        entries,
        truncated: walker.truncated,
    })
}

struct Walker<'a> {
    root: &'a Path,
    /// Real paths of the folders being visited, so that link loops end.
    ancestors: Vec<PathBuf>,
    count: usize,
    truncated: bool,
}

impl Walker<'_> {
    fn list(&mut self, folder: &Path, relative: &str) -> std::io::Result<Vec<Entry>> {
        let mut entries = Vec::new();
        for item in fs::read_dir(folder)? {
            let Ok(item) = item else { continue };
            let os_name = item.file_name();
            let name = os_name.to_string_lossy().into_owned();
            if name == ".git" || name.starts_with(TEMP_PREFIX) {
                continue;
            }
            if self.count >= MAX_ENTRIES {
                self.truncated = true;
                break;
            }
            self.count += 1;
            let path = if relative.is_empty() {
                name.clone()
            } else {
                format!("{relative}/{name}")
            };
            let (kind, children) = if os_name.to_str().is_none() {
                (EntryKind::Blocked, Vec::new())
            } else {
                self.inspect(&item.path(), &path)
            };
            entries.push(Entry {
                is_build: is_build_output(&name, relative.is_empty(), kind),
                name,
                path,
                kind,
                children,
            });
        }
        entries.sort_by_cached_key(|e| {
            (
                e.kind != EntryKind::Folder,
                e.name.to_lowercase(),
                e.name.clone(),
            )
        });
        Ok(entries)
    }

    fn inspect(&mut self, path: &Path, relative: &str) -> (EntryKind, Vec<Entry>) {
        let blocked = (EntryKind::Blocked, Vec::new());
        let Ok(real) = path.canonicalize() else {
            return blocked;
        };
        if !real.starts_with(self.root) {
            return blocked;
        }
        let Ok(metadata) = fs::metadata(&real) else {
            return blocked;
        };
        if metadata.is_file() {
            return (EntryKind::File, Vec::new());
        }
        if !metadata.is_dir() || self.ancestors.contains(&real) {
            return blocked;
        }
        if self.ancestors.len() >= MAX_DEPTH {
            self.truncated = true;
            return (EntryKind::Folder, Vec::new());
        }
        self.ancestors.push(real.clone());
        let children = self.list(&real, relative);
        self.ancestors.pop();
        children.map_or(blocked, |children| (EntryKind::Folder, children))
    }
}

fn is_build_output(name: &str, top_level: bool, kind: EntryKind) -> bool {
    match kind {
        EntryKind::Folder => top_level && name == BUILD_DIR,
        EntryKind::File => {
            let lower = name.to_lowercase();
            BUILD_SUFFIXES
                .iter()
                .any(|suffix| lower.ends_with(suffix) && lower.len() > suffix.len())
        }
        EntryKind::Blocked => false,
    }
}

pub fn read_text(root: &ProjectRoot, relative: &str) -> Result<TextFile> {
    let bytes = read_limited(&root.resolve_existing(relative)?, relative, MAX_TEXT_MB)?;
    let version = fingerprint(&bytes);
    let text = String::from_utf8(bytes).map_err(|_| AppError::NotText(relative.to_owned()))?;
    if text.contains('\0') {
        return Err(AppError::NotText(relative.to_owned()));
    }
    let line_ending = detect_line_ending(&text);
    let content = if text.contains('\r') {
        text.replace("\r\n", "\n").replace('\r', "\n")
    } else {
        text
    };
    Ok(TextFile {
        content,
        line_ending,
        version,
    })
}

pub fn read_image(root: &ProjectRoot, relative: &str) -> Result<Vec<u8>> {
    read_limited(&root.resolve_existing(relative)?, relative, MAX_IMAGE_MB)
}

/// Reads a finished PDF whose location was already resolved inside the project.
pub fn read_pdf(resolved: &Path) -> Result<Vec<u8>> {
    let shown = resolved.file_name().unwrap_or_default().to_string_lossy();
    read_limited(resolved, &shown, MAX_PDF_MB)
}

/// Saves text atomically: the new content is written to a temporary file in the same folder
/// and then renamed into place, so a crash leaves either the old file or the new one.
///
/// `expected` is the fingerprint the caller last saw, or `None` when the file must not exist
/// yet. If the disk doesn't match, nothing is written and [`AppError::Conflict`] is returned.
pub fn write_text(
    root: &ProjectRoot,
    relative: &str,
    content: &str,
    line_ending: LineEnding,
    expected: Option<&str>,
) -> Result<String> {
    let bytes = match line_ending {
        LineEnding::Lf => content.to_owned(),
        LineEnding::Crlf => content.replace('\n', "\r\n"),
        LineEnding::Cr => content.replace('\n', "\r"),
    }
    .into_bytes();

    match expected {
        Some(expected) => {
            let target = match root.resolve_existing(relative) {
                Err(AppError::NotFound(_)) => return Err(AppError::Conflict(relative.to_owned())),
                other => other?,
            };
            // Renaming over a file ignores its own permissions, so check that it is writable.
            let current = OpenOptions::new()
                .read(true)
                .write(true)
                .open(&target)
                .map_err(|e| AppError::io(format!("save “{relative}”"), e))?;
            let on_disk = read_limited(&target, relative, u64::MAX)?;
            if fingerprint(&on_disk) != expected {
                return Err(AppError::Conflict(relative.to_owned()));
            }
            let permissions = current
                .metadata()
                .map_err(|e| AppError::io(format!("save “{relative}”"), e))?
                .permissions();
            replace_file(&target, &bytes, Some(permissions))
                .map_err(|e| AppError::io(format!("save “{relative}”"), e))?;
        }
        None => {
            let target = root.resolve_entry(relative)?;
            create_file(&target, &bytes).map_err(|e| match e.kind() {
                ErrorKind::AlreadyExists => AppError::Conflict(relative.to_owned()),
                _ => AppError::io(format!("save “{relative}”"), e),
            })?;
        }
    }
    Ok(fingerprint(&bytes))
}

/// Atomically replaces `target`, or creates it when it doesn't exist.
pub fn replace_file(
    target: &Path,
    bytes: &[u8],
    permissions: Option<Permissions>,
) -> std::io::Result<()> {
    let (temp, folder) = write_temp(target, bytes)?;
    if let Some(permissions) = permissions {
        temp.as_file().set_permissions(permissions)?;
    }
    temp.as_file().sync_all()?;
    temp.persist(target).map_err(|e| e.error)?;
    sync_folder(&folder);
    Ok(())
}

/// Atomically creates `target`, failing with `AlreadyExists` instead of replacing anything.
fn create_file(target: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let (temp, folder) = write_temp(target, bytes)?;
    temp.as_file().sync_all()?;
    temp.persist_noclobber(target).map_err(|e| e.error)?;
    sync_folder(&folder);
    Ok(())
}

fn write_temp(target: &Path, bytes: &[u8]) -> std::io::Result<(tempfile::NamedTempFile, PathBuf)> {
    let folder = target
        .parent()
        .ok_or_else(|| std::io::Error::from(ErrorKind::InvalidInput))?;
    let mut temp = tempfile::Builder::new()
        .prefix(TEMP_PREFIX)
        // The usual default for new files; the user's umask still applies.
        .permissions(Permissions::from_mode(0o666))
        .tempfile_in(folder)?;
    temp.write_all(bytes)?;
    Ok((temp, folder.to_path_buf()))
}

/// Makes the rename itself durable. Some filesystems don't support this, and by now the save
/// has already succeeded, so failure is not an error.
fn sync_folder(folder: &Path) {
    if let Ok(handle) = File::open(folder) {
        let _ = handle.sync_all();
    }
}

pub fn create_entry(root: &ProjectRoot, parent: &str, name: &str, folder: bool) -> Result<String> {
    let target = root.resolve_new(parent, name)?;
    let created = if folder {
        fs::create_dir(&target)
    } else {
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)
            .map(drop)
    };
    created.map_err(|e| exists_or_io(name, format!("create “{name}”"), e))?;
    Ok(join_relative(parent, name))
}

/// Renames an entry within its folder and returns its new relative path.
pub fn rename_entry(root: &ProjectRoot, relative: &str, new_name: &str) -> Result<String> {
    validate_name(new_name)?;
    let source = root.resolve_entry(relative)?;
    fs::symlink_metadata(&source).map_err(|e| not_found_or_io(relative, e))?;
    let parent = relative.rsplit_once('/').map_or("", |(parent, _)| parent);
    let target = root.resolve_new(parent, new_name)?;
    if source != target {
        rename_no_replace(&source, &target)
            .map_err(|e| exists_or_io(new_name, format!("rename “{relative}”"), e))?;
    }
    Ok(join_relative(parent, new_name))
}

/// `std::fs::rename` silently replaces an existing file, so ask the kernel not to.
fn rename_no_replace(source: &Path, target: &Path) -> std::io::Result<()> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};
    use rustix::io::Errno;
    match renameat_with(CWD, source, CWD, target, RenameFlags::NOREPLACE) {
        Ok(()) => Ok(()),
        // Some filesystems (such as certain network mounts) lack this flag.
        Err(Errno::INVAL | Errno::NOSYS | Errno::OPNOTSUPP) => {
            if fs::symlink_metadata(target).is_ok() {
                return Err(ErrorKind::AlreadyExists.into());
            }
            fs::rename(source, target)
        }
        Err(errno) => Err(errno.into()),
    }
}

pub fn trash_entry(root: &ProjectRoot, relative: &str) -> Result<()> {
    let target = root.resolve_entry(relative)?;
    fs::symlink_metadata(&target).map_err(|e| not_found_or_io(relative, e))?;
    let moved = if snap::inside() {
        // Only the system can reach the user's trash from there, and GIO knows how to ask it.
        gio::File::for_path(&target)
            .trash(gio::Cancellable::NONE)
            .map_err(|e| e.to_string())
    } else {
        trash::delete(&target).map_err(|e| match e {
            trash::Error::FileSystem { source, .. } => source.to_string(),
            other => other.to_string(),
        })
    };
    moved.map_err(|reason| AppError::Trash {
        name: relative.to_owned(),
        reason,
    })
}

fn exists_or_io(name: &str, action: String, error: std::io::Error) -> AppError {
    match error.kind() {
        ErrorKind::AlreadyExists => AppError::AlreadyExists(name.to_owned()),
        _ => AppError::io(action, error),
    }
}

fn join_relative(parent: &str, name: &str) -> String {
    if parent.is_empty() {
        name.to_owned()
    } else {
        format!("{parent}/{name}")
    }
}

/// Reads a source file only to look something up in it. Old files may not be UTF-8, but the
/// commands that matter are plain ASCII.
pub fn read_source(root: &ProjectRoot, relative: &str) -> Result<String> {
    let bytes = read_limited(&root.resolve_existing(relative)?, relative, MAX_TEXT_MB)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn read_limited(path: &Path, shown: &str, limit_mb: u64) -> Result<Vec<u8>> {
    let metadata = fs::metadata(path).map_err(|e| not_found_or_io(shown, e))?;
    // Checked before opening, because opening a named pipe would block forever.
    if !metadata.is_file() {
        return Err(AppError::NotAFile(shown.to_owned()));
    }
    let limit = limit_mb.saturating_mul(1024 * 1024);
    let too_large = || AppError::TooLarge {
        name: shown.to_owned(),
        limit_mb,
    };
    if metadata.len() > limit {
        return Err(too_large());
    }
    let mut bytes = Vec::new();
    File::open(path)
        .and_then(|file| file.take(limit.saturating_add(1)).read_to_end(&mut bytes))
        .map_err(|e| not_found_or_io(shown, e))?;
    if bytes.len() as u64 > limit {
        return Err(too_large());
    }
    Ok(bytes)
}

fn fingerprint(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}

/// Picks the line ending the file uses most.
fn detect_line_ending(text: &str) -> LineEnding {
    let crlf = text.matches("\r\n").count();
    let lf = text.matches('\n').count() - crlf;
    let cr = text.matches('\r').count() - crlf;
    if crlf > lf && crlf >= cr {
        LineEnding::Crlf
    } else if cr > lf {
        LineEnding::Cr
    } else {
        LineEnding::Lf
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn project(files: &[(&str, &str)]) -> (tempfile::TempDir, ProjectRoot) {
        let tmp = tempfile::tempdir().unwrap();
        let folder = tmp.path().join("proj");
        fs::create_dir(&folder).unwrap();
        for (path, content) in files {
            let path = folder.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        }
        let root = ProjectRoot::open(&folder).unwrap();
        (tmp, root)
    }

    fn save(root: &ProjectRoot, path: &str, text: &str, expected: Option<&str>) -> Result<String> {
        write_text(root, path, text, LineEnding::Lf, expected)
    }

    fn names(entries: &[Entry]) -> Vec<&str> {
        entries.iter().map(|e| e.name.as_str()).collect()
    }

    #[test]
    fn saves_and_reports_a_matching_version() {
        let (_tmp, root) = project(&[("main.tex", "old")]);
        let opened = read_text(&root, "main.tex").unwrap();
        let version = save(&root, "main.tex", "new", Some(&opened.version)).unwrap();
        let reopened = read_text(&root, "main.tex").unwrap();
        assert_eq!(reopened.content, "new");
        assert_eq!(reopened.version, version);
        assert_eq!(
            fs::read_dir(root.path()).unwrap().count(),
            1,
            "temp file left"
        );
    }

    #[test]
    fn never_overwrites_an_outside_change() {
        let (_tmp, root) = project(&[("main.tex", "old")]);
        let opened = read_text(&root, "main.tex").unwrap();
        fs::write(root.path().join("main.tex"), "changed elsewhere").unwrap();
        let result = save(&root, "main.tex", "mine", Some(&opened.version));
        assert!(matches!(result, Err(AppError::Conflict(_))));
        assert_eq!(
            read_text(&root, "main.tex").unwrap().content,
            "changed elsewhere"
        );
    }

    #[test]
    fn deleted_and_reappeared_files_are_conflicts() {
        let (_tmp, root) = project(&[("main.tex", "old")]);
        let opened = read_text(&root, "main.tex").unwrap();
        fs::remove_file(root.path().join("main.tex")).unwrap();
        let result = save(&root, "main.tex", "mine", Some(&opened.version));
        assert!(matches!(result, Err(AppError::Conflict(_))));

        save(&root, "main.tex", "mine", None).unwrap();
        let result = save(&root, "main.tex", "again", None);
        assert!(matches!(result, Err(AppError::Conflict(_))));
        assert_eq!(read_text(&root, "main.tex").unwrap().content, "mine");
    }

    #[test]
    fn keeps_permissions_and_respects_read_only() {
        let (_tmp, root) = project(&[("run.tex", "a")]);
        let path = root.path().join("run.tex");
        fs::set_permissions(&path, Permissions::from_mode(0o754)).unwrap();
        let version = read_text(&root, "run.tex").unwrap().version;
        let version = save(&root, "run.tex", "b", Some(&version)).unwrap();
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o754
        );

        fs::set_permissions(&path, Permissions::from_mode(0o444)).unwrap();
        // Root may write to read-only files, so there is nothing to check in that case.
        if OpenOptions::new().write(true).open(&path).is_err() {
            assert!(save(&root, "run.tex", "c", Some(&version)).is_err());
            assert_eq!(fs::read_to_string(&path).unwrap(), "b");
        }
    }

    #[test]
    fn saving_through_a_link_keeps_the_link() {
        let (_tmp, root) = project(&[("chapters/one.tex", "one")]);
        let link = root.path().join("alias.tex");
        symlink("chapters/one.tex", &link).unwrap();
        let version = read_text(&root, "alias.tex").unwrap().version;
        save(&root, "alias.tex", "two", Some(&version)).unwrap();
        assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(read_text(&root, "chapters/one.tex").unwrap().content, "two");
    }

    #[test]
    fn cannot_write_through_an_escaping_link() {
        let (tmp, root) = project(&[]);
        let outside = tmp.path().join("outside.tex");
        fs::write(&outside, "safe").unwrap();
        symlink(&outside, root.path().join("link.tex")).unwrap();
        let version = fingerprint(b"safe");
        assert!(matches!(
            save(&root, "link.tex", "hacked", Some(&version)),
            Err(AppError::OutsideProject(_))
        ));
        assert!(save(&root, "link.tex", "hacked", None).is_err());
        assert_eq!(fs::read_to_string(&outside).unwrap(), "safe");
    }

    #[test]
    fn line_endings_survive_a_round_trip() {
        for (text, ending) in [
            ("a\r\nb\r\n", LineEnding::Crlf),
            ("a\nb\n", LineEnding::Lf),
            ("a\rb\r", LineEnding::Cr),
        ] {
            let (_tmp, root) = project(&[("main.tex", text)]);
            let opened = read_text(&root, "main.tex").unwrap();
            assert_eq!(opened.content, "a\nb\n");
            assert_eq!(opened.line_ending, ending);
            let version = write_text(
                &root,
                "main.tex",
                &opened.content,
                ending,
                Some(&opened.version),
            );
            assert_eq!(version.unwrap(), opened.version);
        }
    }

    #[test]
    fn refuses_binary_and_non_utf8_text() {
        let (_tmp, root) = project(&[("nul.tex", "a\0b")]);
        fs::write(root.path().join("latin1.tex"), b"caf\xe9").unwrap();
        for name in ["nul.tex", "latin1.tex"] {
            assert!(matches!(read_text(&root, name), Err(AppError::NotText(_))));
        }
    }

    #[test]
    fn create_and_rename_never_replace() {
        let (_tmp, root) = project(&[("a.tex", "a"), ("b.tex", "b"), ("sub/c.tex", "c")]);
        let exists = |r: Result<String>| matches!(r, Err(AppError::AlreadyExists(_)));
        assert!(exists(create_entry(&root, "", "a.tex", false)));
        assert!(exists(create_entry(&root, "", "sub", true)));
        assert!(exists(rename_entry(&root, "a.tex", "b.tex")));
        assert_eq!(read_text(&root, "b.tex").unwrap().content, "b");

        assert_eq!(
            create_entry(&root, "sub", "d.tex", false).unwrap(),
            "sub/d.tex"
        );
        assert_eq!(
            rename_entry(&root, "sub/c.tex", "e.tex").unwrap(),
            "sub/e.tex"
        );
        assert_eq!(rename_entry(&root, "sub", "parts").unwrap(), "parts");
        assert_eq!(read_text(&root, "parts/e.tex").unwrap().content, "c");
        assert!(rename_entry(&root, "a.tex", "../out.tex").is_err());
    }

    #[test]
    fn lists_folders_first_and_marks_build_output() {
        let (_tmp, root) = project(&[
            ("main.tex", ""),
            ("main.synctex.gz", ""),
            ("Appendix.tex", ""),
            ("build/main.pdf", ""),
            ("chapters/one.aux", ""),
            ("chapters/build/x.tex", ""),
            (".git/config", ""),
            (".latexmkrc", ""),
        ]);
        let tree = list_tree(&root).unwrap();
        assert_eq!(
            names(&tree.entries),
            [
                "build",
                "chapters",
                ".latexmkrc",
                "Appendix.tex",
                "main.synctex.gz",
                "main.tex"
            ]
        );
        let build: Vec<_> = tree.entries.iter().filter(|e| e.is_build).collect();
        assert_eq!(build.len(), 2);
        let chapters = &tree.entries[1].children;
        assert_eq!(chapters[0].path, "chapters/build");
        assert!(
            !chapters[0].is_build,
            "only the top-level build folder is output"
        );
        assert!(chapters[1].is_build);
    }

    #[test]
    fn listing_blocks_escaping_broken_and_looping_links() {
        let (tmp, root) = project(&[("sub/a.tex", "")]);
        symlink(tmp.path(), root.path().join("escape")).unwrap();
        symlink("nowhere", root.path().join("broken")).unwrap();
        symlink("..", root.path().join("sub/loop")).unwrap();
        let tree = list_tree(&root).unwrap();
        let kind =
            |entries: &[Entry], name: &str| entries.iter().find(|e| e.name == name).unwrap().kind;
        assert_eq!(kind(&tree.entries, "escape"), EntryKind::Blocked);
        assert_eq!(kind(&tree.entries, "broken"), EntryKind::Blocked);
        assert_eq!(kind(&tree.entries[0].children, "loop"), EntryKind::Blocked);
    }
}
