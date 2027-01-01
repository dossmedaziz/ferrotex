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
}
