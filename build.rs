//! Packs the icons and the editor's colours into the program.

fn main() {
    glib_build_tools::compile_resources(
        &["data/resources"],
        "data/resources/texdesk.gresource.xml",
        "texdesk.gresource",
    );
}
