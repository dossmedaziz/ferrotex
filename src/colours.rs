//! The colours of the source text. GtkSourceView only reads them from files, so they are kept in
//! the app's own config folder.

use std::fs;
use std::path::{Path, PathBuf};

use crate::error::{AppError, Result};
use crate::files::replace_file;
use crate::settings::CONFIG_FOLDER;

pub const DARK: &str = "texdesk-dark";
pub const LIGHT: &str = "texdesk-light";

const SCHEMES: [(&str, &str); 2] = [
    (DARK, include_str!("../data/colours/texdesk-dark.xml")),
    (LIGHT, include_str!("../data/colours/texdesk-light.xml")),
];

/// Writes the files, unless they are there already. Returns the folder they are in.
pub fn install(config_dir: &Path) -> Result<PathBuf> {
    let failed = |e| AppError::io("save the colours of the editor", e);
    let folder = config_dir.join(CONFIG_FOLDER).join("colours");
    fs::create_dir_all(&folder).map_err(failed)?;
    for (name, content) in SCHEMES {
        let file = folder.join(format!("{name}.xml"));
        // Another version of the app may have left other colours.
        if !fs::read(&file).is_ok_and(|found| found == content.as_bytes()) {
            replace_file(&file, content.as_bytes(), None).map_err(failed)?;
        }
    }
    Ok(folder)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replaces_colours_of_another_version() {
        let tmp = tempfile::tempdir().unwrap();
        let folder = install(tmp.path()).unwrap();
        let file = folder.join("texdesk-dark.xml");
        fs::write(&file, "old").unwrap();
        install(tmp.path()).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), SCHEMES[0].1);
        for (name, content) in SCHEMES {
            assert!(content.contains(&format!("id=\"{name}\"")));
        }
    }
}
