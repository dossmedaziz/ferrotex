//! Starting programs that are installed on the computer.

use std::{
    env,
    ffi::{OsStr, OsString},
    os::unix::ffi::{OsStrExt, OsStringExt},
    process::Command,
};

use crate::snap;

/// A command for an installed program, with the arguments still to be added.
///
/// An AppImage points variables such as `LD_LIBRARY_PATH` and `PYTHONHOME` at the libraries it
/// brings along. Those are for this app only: LaTeX and what it starts would load the wrong ones
/// and crash, so they get the variables without the AppImage's folders.
pub fn installed(name: &str) -> Command {
    let mut command = Command::new(name);
    if let Some(app_dir) = env::var_os("APPDIR").filter(|dir| dir.as_bytes().starts_with(b"/")) {
        for (variable, value) in env::vars_os() {
            match without_folder(&value, &app_dir) {
                Cleaned::Unchanged => {}
                Cleaned::Changed(value) => {
                    command.env(variable, value);
                }
                Cleaned::Empty => {
                    command.env_remove(variable);
                }
            }
        }
    }
    if let Some(fonts) = snap::latex_fonts() {
        command.env("FONTCONFIG_FILE", fonts);
    }
    command
}

#[derive(Debug, PartialEq)]
enum Cleaned {
    Unchanged,
    Changed(OsString),
    Empty,
}

/// Removes the entries inside `folder` from a list separated by colons.
fn without_folder(value: &OsStr, folder: &OsStr) -> Cleaned {
    let folder = folder.as_bytes();
    let folder = folder.strip_suffix(b"/").unwrap_or(folder);
    let inside = |entry: &[u8]| {
        entry
            .strip_prefix(folder)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(b"/"))
    };
    let entries = || value.as_bytes().split(|byte| *byte == b':');
    if folder.is_empty() || !entries().any(inside) {
        return Cleaned::Unchanged;
    }
    // The AppImage leaves an empty entry behind when a variable wasn't set before. For the
    // library path that would mean the current folder.
    let rest: Vec<_> = entries()
        .filter(|entry| !entry.is_empty() && !inside(entry))
        .collect();
    if rest.is_empty() {
        Cleaned::Empty
    } else {
        Cleaned::Changed(OsString::from_vec(rest.join(&b':')))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clean(value: &str) -> Cleaned {
        without_folder(OsStr::new(value), OsStr::new("/tmp/.mount_a"))
    }

    #[test]
    fn removes_only_the_folders_of_the_appimage() {
        assert_eq!(clean("/tmp/.mount_a/usr/"), Cleaned::Empty);
        assert_eq!(
            clean("/tmp/.mount_a/usr/lib/:/tmp/.mount_a/lib/:"),
            Cleaned::Empty
        );
        assert_eq!(
            clean("/tmp/.mount_a/usr/bin/:/home/me/bin:/usr/bin"),
            Cleaned::Changed("/home/me/bin:/usr/bin".into())
        );
    }

    #[test]
    fn leaves_other_variables_alone() {
        for value in ["", "/usr/bin:/bin", ".:/home/me/tex//:", "/tmp/.mount_ab/x"] {
            assert_eq!(clean(value), Cleaned::Unchanged, "{value}");
        }
    }
}
