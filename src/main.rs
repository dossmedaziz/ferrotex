//! A LaTeX editor for ordinary folders, made with GTK.

// Everywhere outside the tests, a failure has to become a message for the user.
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

mod compile;
mod edits;
mod error;
mod files;
mod index;
mod latex;
mod paths;
mod problems;
mod program;
mod project;
mod recent;
mod settings;
mod single;
mod snap;
mod state;
mod sync;
mod templates;
mod ui;
mod watcher;

/// The name people see. The program and its config folder are named in `Cargo.toml`.
const APP_NAME: &str = "TexDesk";
/// Also the name of the desktop file and the icon.
const APP_ID: &str = "dev.texdesk.editor";

fn main() -> gtk::glib::ExitCode {
    ui::run()
}
