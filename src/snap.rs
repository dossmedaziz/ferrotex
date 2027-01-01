//! What is different when the app runs as a snap. It then brings its own LaTeX system, has its own
//! home folder, and reaches the user's files only through what the system allows.

use std::env;
use std::path::{Path, PathBuf};

/// Whether this program comes from a snap.
///
/// The variable alone says little: a terminal that is a snap itself passes it on to what runs in it.
pub fn inside() -> bool {
    env::var_os("SNAP").is_some_and(|snap| {
        env::current_exe().is_ok_and(|program| is_from(&program, Path::new(&snap)))
    })
}

fn is_from(program: &Path, snap: &Path) -> bool {
    snap.is_absolute() && snap.parent().is_some() && program.starts_with(snap)
}

/// The user's own home folder. `HOME` is a folder for this snap only.
pub fn real_home() -> Option<PathBuf> {
    env::var_os("SNAP_REAL_HOME")
        .map(PathBuf::from)
        .filter(|home| inside() && home.is_absolute())
}

/// Whether the user chose this at a place where the snap has no access itself. The system then
/// passes it on at a place like `/run/user/1000/doc/1a2b3c/thesis.pdf`.
fn is_passed_on(path: &Path) -> bool {
    path.strip_prefix("/run/user")
        .is_ok_and(|rest| rest.iter().nth(1).is_some_and(|part| part == "doc"))
}

/// LaTeX can't work in a folder that is only passed on. Explains what to do instead.
pub fn explain_no_access(folder: &Path) -> Option<String> {
    is_passed_on(folder).then(|| {
        format!(
            "This app has no access to “{}”. It can use folders in your home folder, except \
             hidden ones. For a USB stick or another disk, run this in a terminal, then choose the \
             folder again: sudo snap connect texdesk:removable-media",
            name_to_show(folder)
        )
    })
}

/// What to call a file that the user has chosen. Only the name of one that is passed on is from
/// them.
pub fn name_to_show(file: &Path) -> String {
    match file.file_name() {
        Some(name) if is_passed_on(file) => name.to_string_lossy().into_owned(),
        _ => file.display().to_string(),
    }
}

/// Where the fonts are that come with LaTeX, in the form that XeLaTeX needs to find them by name.
/// Only for LaTeX, because this app would otherwise go through all of them when it starts.
pub fn latex_fonts() -> Option<PathBuf> {
    let file = Path::new(&env::var_os("SNAP")?).join("etc/latex-fonts.conf");
    (inside() && file.is_file()).then_some(file)
}

/// Explains what to do about a package that doesn't come with the snap. Nobody can add to it.
pub fn explain_missing_package(message: &str) -> Option<String> {
    let (name, _) = message.strip_prefix("File `")?.split_once("' not found")?;
    let extension = Path::new(name).extension()?;
    (extension == "sty" || extension == "cls").then(|| {
        format!(
            "{message} It doesn't come with this app. Put it in the project folder, or in \
             texmf/tex/latex in your home folder to use it in every project."
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_snap_around_the_app_is_not_the_app_as_a_snap() {
        let from = |program: &str, snap: &str| is_from(Path::new(program), Path::new(snap));
        assert!(from("/snap/texdesk/x1/bin/texdesk", "/snap/texdesk/x1"));
        assert!(!from("/usr/bin/texdesk", "/snap/code/287"));
        assert!(!from("/snap/texdesk/x10/bin/texdesk", "/snap/texdesk/x1"));
        assert!(!from("/usr/bin/texdesk", "/") && !from("/usr/bin/texdesk", ""));
    }

    #[test]
    fn explains_missing_packages_but_not_missing_pictures() {
        let text = explain_missing_package("File `nosuchpkg.sty' not found.").unwrap_or_default();
        assert!(text.starts_with("File `nosuchpkg.sty' not found. It doesn't come with"));
        assert_eq!(explain_missing_package("File `plot.png' not found."), None);
        assert_eq!(
            explain_missing_package("Undefined control sequence: \\x"),
            None
        );
    }

    #[test]
    fn shows_names_that_mean_something() {
        let shown = |path: &str| name_to_show(Path::new(path));
        assert_eq!(shown("/home/me/a.pdf"), "/home/me/a.pdf");
        assert_eq!(shown("/run/user/1000/doc/1a2b/a.pdf"), "a.pdf");
        assert_eq!(shown("/run/user/1000/a.pdf"), "/run/user/1000/a.pdf");

        let explained = |path: &str| explain_no_access(Path::new(path));
        assert!(explained("/home/me/doc/thesis").is_none());
        let text = explained("/run/user/1000/doc/1a2b/thesis").unwrap();
        assert!(text.contains("“thesis”"), "{text}");
    }
}
