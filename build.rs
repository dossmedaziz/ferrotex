//! Packs the icons into the program.

fn main() {
    glib_build_tools::compile_resources(
        &["data/resources", "data"],
        "data/resources/texdesk.gresource.xml",
        "texdesk.gresource",
    );
}
