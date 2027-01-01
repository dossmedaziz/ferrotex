# TexDesk

A LaTeX editor for Linux that works like an online one, but offline and on ordinary folders: files
on the left, the source in the middle, the PDF on the right.

- Your project is a normal folder. There is no import and no database, and nothing is uploaded.
- Compiles with the LaTeX system on your computer: pdfLaTeX, XeLaTeX or LuaLaTeX, with BibTeX or
  Biber where the document needs it.
- Lists errors and warnings; click one to go to its line.
- Jumps from a line to its place in the PDF, and back.
- Completes commands, environments, `\ref` labels and `\cite` keys.
- Light and dark themes, which follow your system's colours, accent and fonts.

![The dark theme: the files, the source and the PDF next to each other](docs/screenshots/editor-dark.png)

| Errors and warnings, with a click to their line | Suggestions while you type |
| --- | --- |
| ![The list of problems after a failed compile](docs/screenshots/errors.png) | ![Commands that start with what was typed](docs/screenshots/suggestions.png) |
| **The light theme** | **The welcome screen** |
| ![The same project in the light theme](docs/screenshots/editor-light.png) | ![New project, open folder and recent projects](docs/screenshots/welcome.png) |

## Install

From the folder with the source:

```bash
./install.sh
```

This installs the package in `target/packages`, or builds it first if there is none, which needs
Docker. After changing the source, use `./install.sh --build`. If you only have the packages, follow
the steps for your system below.

### Ubuntu, Debian and similar

```bash
sudo apt install ./TexDesk_0.5.0_amd64.deb
```

This also installs a basic LaTeX system, unless your apt is set to skip recommended packages.
TexDesk then appears in the application menu. To remove it: `sudo apt remove tex-desk`.

### Other distributions

The AppImage is a single file that needs no installation:

```bash
chmod +x TexDesk_0.5.0_amd64.AppImage
./TexDesk_0.5.0_amd64.AppImage
```

If it complains about FUSE, start it with `APPIMAGE_EXTRACT_AND_RUN=1` in front.

Both packages are for 64-bit Intel and AMD computers with Ubuntu 22.04, Debian 12 or anything newer.

### LaTeX

TexDesk needs `latexmk` and a TeX system. If something is missing when you compile, it shows the
command that installs it. For a fuller set, with XeLaTeX, LuaLaTeX and Biber:

| System         | Command |
| -------------- | ------- |
| Debian, Ubuntu | `sudo apt install latexmk texlive-latex-extra texlive-fonts-recommended texlive-xetex texlive-luatex texlive-bibtex-extra biber` |
| Fedora         | `sudo dnf install latexmk biber texlive-collection-latexextra texlive-collection-fontsrecommended texlive-collection-xetex texlive-collection-luatex /usr/bin/synctex` |
| Arch Linux     | `sudo pacman -S texlive-binextra texlive-latexextra texlive-fontsrecommended texlive-xetex texlive-luatex texlive-bibtexextra biber` |

## Use

Create a project from a template, or open a folder that has a `.tex` file in it.

**What gets compiled.** The file you have open, if it has a `\documentclass` line. So in a folder with
a CV and a cover letter, open the one you want and press Compile. If the open file is only part of a
document, such as a chapter or a bibliography, TexDesk compiles the document you compiled last. You
can pick another one for that in the compile options, next to the Compile button.

The buttons on the far left show and hide the files, the PDF and the list of problems.

| Keys                   | Action |
| ---------------------- | ------ |
| Ctrl+Enter             | Save everything and compile |
| Ctrl+S                 | Save |
| Ctrl+J                 | Show the current line in the PDF |
| Double-click or Ctrl+click in the PDF | Go to that place in the source |
| Ctrl+F                 | Search in the source, or in the PDF if you clicked there last |
| Ctrl+Space             | Suggest commands, labels and citations |
| Ctrl+/                 | Turn the selected lines into comments, and back |
| Ctrl+N, Ctrl+O         | New project, open folder |
| Ctrl+W                 | Close the tab |
| Ctrl+Page Up/Page Down | Switch tabs |
| Ctrl+,                 | Settings |

**Where things are kept.** The PDF and LaTeX's temporary files go into `build/` inside the project.
You can delete that folder at any time. Settings, the list of recent projects and the open tabs of
each project are in `~/.config/texdesk/`.

**Shell escape.** Some packages, such as `minted`, run other programs while compiling. This is off,
because it lets a document run any command on your computer. You can turn it on for a single project
in the compile options, next to the Compile button. Only do that for documents you trust.

## Development

TexDesk is written in Rust, with GTK 4 and libadwaita for the window, GtkSourceView for the editor
and Poppler for the PDF. You need Rust 1.94 or newer and those libraries:

| System         | Command |
| -------------- | ------- |
| Debian, Ubuntu | `sudo apt install build-essential pkg-config libadwaita-1-dev libgtksourceview-5-dev libpoppler-glib-dev` |
| Fedora         | `sudo dnf install gcc pkgconf-pkg-config glib2-devel libadwaita-devel gtksourceview5-devel poppler-glib-devel` |
| Arch Linux     | `sudo pacman -S base-devel glib2-devel libadwaita gtksourceview5 poppler-glib` |

```bash
cargo run
```

### Checks

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

The tests that compile real documents are skipped if LaTeX isn't installed.

### Packages

```bash
packaging/build.sh
```

This needs Docker. A program only runs on systems at least as new as the one it was built on, so the
script builds in an Ubuntu 22.04 container. The first time takes a while and downloads about a
gigabyte. The results are in `target/packages/`.

The version number is in `Cargo.toml` and `snap/snapcraft.yaml`. Add each release to `data/dev.texdesk.editor.metainfo.xml` too,
which is what app stores show.

### Snap

```bash
packaging/build-snap.sh
```

This needs snapcraft and LXD, and downloads about two gigabytes the first time. The snap is strictly
confined, so it can't use the LaTeX system of the computer and brings its own. `snap/snapcraft.yaml`
lists the TeX Live packages in it, and `snap/local/font-families.txt` the extra fonts.
`src/snap.rs` has what the app does differently there.

If the build stops at "Waiting for networking" while Docker is installed: Docker blocks the network
of LXD containers. The [LXD documentation](https://documentation.ubuntu.com/lxd/latest/howto/network_bridge_firewalld/)
explains how to allow it.

To try the result on this computer, without a store:

```bash
sudo snap install --dangerous ./target/packages/texdesk_0.5.0_amd64.snap
```

The snap `review-tools` has the checks that the Snap Store does on every upload. It needs about 5 GB
of free space in `/tmp`, and only reads files outside hidden folders:

```bash
review-tools.snap-review ./target/packages/texdesk_0.5.0_amd64.snap
```

### How it is put together

- The files directly in `src`, and `src/latex`, do everything that touches the computer: files,
  compiling, reading logs, SyncTeX, settings. `paths.rs` makes sure that only files inside the open
  project can be reached.
- `src/ui` is the window. It never reads or writes project files itself. `src/ui/pdf` is the PDF
  viewer.
- `src/ui/style.css` has the shapes and sizes of the window. The colours and fonts are the system's.
  `data/resources` has the icons.
- `templates` has the templates for new projects.
- `docs/screenshots` has the pictures of this page.

### Changing the name

- `snap/snapcraft.yaml` and the files in `snap/gui` have the name of the snap.
- `APP_NAME` in `src/main.rs` is the name people see. `APP_ID` below it should change along with it,
  and so should the path in `data/resources/texdesk.gresource.xml`, which is the same with slashes.
- `name` in `Cargo.toml` is the name of the program and of its folder in `~/.config`.
- The desktop file and the icons in `data` are named after `APP_ID`. The files for app
  stores, `packaging/pack.sh` and `packaging/AppRun` have the names too.

## Licence

TexDesk is free software: you can redistribute it and change it under the terms of the GNU General
Public License, version 3 or (at your option) any later version. The full text is in
[LICENSE](LICENSE). It comes without any warranty.

Documents that you write with TexDesk are yours. That includes those that start from one of the
templates, which you may use without any conditions.

The packages also contain the work of others, under their own licences: the AppImage has libraries
such as Poppler (GPL 2 or 3), and the snap has TeX Live and the programs it needs.
