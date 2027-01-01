//! App settings, stored as JSON in the app's own config folder and never in a project.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{AppError, Result};
use crate::files::replace_file;

/// Name of the folder inside the user's config directory (usually `~/.config`).
pub const CONFIG_FOLDER: &str = env!("CARGO_PKG_NAME");

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeChoice {
    /// Whatever the desktop uses.
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub theme: ThemeChoice,
    /// Text size in the editor, in pixels.
    pub font_size: u8,
    pub autosave: bool,
    pub line_wrap: bool,
    pub show_build_files: bool,
    pub show_file_tree: bool,
    pub show_pdf: bool,
    pub compile_on_save: bool,
    pub show_problems: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: ThemeChoice::System,
            font_size: 15,
            autosave: true,
            line_wrap: true,
            show_build_files: false,
            show_file_tree: true,
            show_pdf: true,
            compile_on_save: false,
            show_problems: false,
        }
    }
}

#[derive(Debug)]
pub struct LoadedSettings {
    pub settings: Settings,
    /// Set when the saved settings could not be used and the defaults apply instead.
    pub warning: Option<String>,
}

#[derive(Debug)]
pub struct SettingsStore {
    file: PathBuf,
}

impl SettingsStore {
    pub fn new(config_dir: &Path) -> Self {
        Self {
            file: config_dir.join(CONFIG_FOLDER).join("settings.json"),
        }
    }

    pub fn load(&self) -> LoadedSettings {
        let defaults = |warning| LoadedSettings {
            settings: Settings::default(),
            warning,
        };
        let text = match fs::read_to_string(&self.file) {
            Ok(text) => text,
            Err(e) if e.kind() == ErrorKind::NotFound => return defaults(None),
            Err(e) => {
                return defaults(Some(format!(
                    "Your settings could not be read, so the defaults are in use: {e}"
                )));
            }
        };
        match serde_json::from_str(&text) {
            Ok(settings) => LoadedSettings {
                settings,
                warning: None,
            },
            Err(e) => {
                // Keep the damaged file, because the next save would replace it.
                let backup = self.file.with_extension("json.bak");
                let kept = match fs::rename(&self.file, &backup) {
                    Ok(()) => format!(" The old file was kept as {}.", backup.display()),
                    Err(_) => String::new(),
                };
                defaults(Some(format!(
                    "Your settings file is damaged ({e}), so the defaults are in use.{kept}"
                )))
            }
        }
    }

    pub fn save(&self, settings: &Settings) -> Result<()> {
        let failed = |e: std::io::Error| {
            AppError::Settings(format!("Your settings could not be saved: {e}"))
        };
        if let Some(folder) = self.file.parent() {
            fs::create_dir_all(folder).map_err(failed)?;
        }
        let json = serde_json::to_vec_pretty(settings).map_err(|e| failed(e.into()))?;
        replace_file(&self.file, &json, None).map_err(failed)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn missing_file_gives_defaults_and_saves_round_trip() {
        let tmp = tempfile::tempdir().unwrap();
        let store = SettingsStore::new(tmp.path());
        let loaded = store.load();
        assert_eq!(loaded.settings, Settings::default());
        assert!(loaded.warning.is_none());

        let changed = Settings {
            autosave: false,
            ..Settings::default()
        };
        store.save(&changed).unwrap();
        assert_eq!(store.load().settings, changed);
    }

    #[test]
    fn unknown_and_missing_fields_are_tolerated() {
        let tmp = tempfile::tempdir().unwrap();
        let store = SettingsStore::new(tmp.path());
        fs::create_dir_all(store.file.parent().unwrap()).unwrap();
        fs::write(&store.file, r#"{"autosave": false, "fromTheFuture": 1}"#).unwrap();
        let loaded = store.load();
        assert!(loaded.warning.is_none());
        assert!(!loaded.settings.autosave);
        assert!(loaded.settings.line_wrap);
        assert_eq!(loaded.settings.theme, ThemeChoice::System);
        fs::write(&store.file, r#"{"theme": "dark"}"#).unwrap();
    }

    #[test]
    fn damaged_file_is_kept_and_reported() {
        let tmp = tempfile::tempdir().unwrap();
        let store = SettingsStore::new(tmp.path());
        fs::create_dir_all(store.file.parent().unwrap()).unwrap();
        fs::write(&store.file, "{oops").unwrap();
        let loaded = store.load();
        assert_eq!(loaded.settings, Settings::default());
        assert!(loaded.warning.is_some());
        let backup = store.file.with_extension("json.bak");
        assert_eq!(fs::read_to_string(backup).unwrap(), "{oops");
    }
}
