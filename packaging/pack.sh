#!/bin/bash
# Puts the finished program into a .deb and an AppImage. build.sh runs this in its container.
set -euo pipefail

name=TexDesk
package=tex-desk
program=texdesk
id=dev.texdesk.editor
maintainer="TexDesk developers <noreply@example.com>"

version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)
output=target/packages
binary=$output/build/release/$program
system=/usr/lib/x86_64-linux-gnu
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# What both packages contain, below a folder that stands for the root of the system.
install_program() {
    install -D -m 755 "$binary" "$1/usr/bin/$program"
    install -D -m 644 "data/$id.desktop" "$1/usr/share/applications/$id.desktop"
    install -D -m 644 "data/$id.metainfo.xml" "$1/usr/share/metainfo/$id.metainfo.xml"
    for size in 32 128 256 512; do
        install -D -m 644 "data/icons/$size/$id.png" \
            "$1/usr/share/icons/hicolor/${size}x$size/apps/$id.png"
    done
}

make_deb() {
    local root=$work/deb
    install_program "$root"

    # Finds out which versions of the libraries the program needs.
    mkdir -p "$work/shlibs/debian"
    printf 'Source: %s\n\nPackage: %s\nArchitecture: amd64\n' "$package" "$package" \
        >"$work/shlibs/debian/control"
    local libraries
    libraries=$(cd "$work/shlibs" && dpkg-shlibdeps -O "$root/usr/bin/$program" \
        | sed -n 's/^shlibs:Depends=//p')

    # How Debian packages state their licence. The full text is part of every Debian system.
    install -d "$root/usr/share/doc/$package"
    cat >"$root/usr/share/doc/$package/copyright" <<EOF
Format: https://www.debian.org/doc/packaging-manuals/copyright-format/1.0/
Upstream-Name: $name
Source: https://github.com/dossmedaziz/ferrotex

Files: *
Copyright: The $name developers
License: GPL-3.0-or-later
 The full text of the GNU General Public License, version 3, is in
 /usr/share/common-licenses/GPL-3.
EOF

    mkdir -p "$root/DEBIAN"
    cat >"$root/DEBIAN/control" <<EOF
Package: $package
Version: $version
Architecture: amd64
Section: tex
Priority: optional
Installed-Size: $(du -sk "$root/usr" | cut -f1)
Maintainer: $maintainer
Depends: $libraries, adwaita-icon-theme, librsvg2-common
Recommends: latexmk, texlive-latex-recommended, texlive-fonts-recommended, poppler-data
Description: Offline LaTeX editor
 Edits and compiles LaTeX projects in ordinary folders, with the files, the
 source and the PDF side by side. Compiling uses the LaTeX system that is
 installed on the computer.
EOF
    dpkg-deb --root-owner-group --build "$root" "$output/${name}_${version}_amd64.deb"
}

# Libraries that come with every desktop system and have to match its drivers, fonts or C library.
# From https://github.com/AppImage/pkg2appimage/blob/master/excludelist, plus the parts of Wayland
# that the graphics drivers use as well.
from_the_system='^(ld-linux.*|lib(c|dl|m|mvec|pthread|resolv|rt|util|stdc\+\+|gcc_s|GL|EGL|GLX'
from_the_system+='|GLdispatch|OpenGL|drm|gbm|glapi|xcb|X11|X11-xcb|fontconfig|freetype|harfbuzz'
from_the_system+='|fribidi|com_err|expat|gpg-error|ICE|SM|p11-kit|uuid|z|wayland-(client|server)))\.so'

# Copies the libraries that a file needs, and the ones those need.
copy_libraries() {
    local file=$1 folder=$2 needed path
    for needed in $(objdump -p "$file" | awk '$1 == "NEEDED" { print $2 }'); do
        if [[ $needed =~ $from_the_system || -e $folder/$needed ]]; then
            continue
        fi
        path=$(ldd "$file" | awk -v name="$needed" '$1 == name { print $3 }')
        install -m 644 "$path" "$folder/$needed"
        copy_libraries "$path" "$folder"
    done
}

make_appimage() {
    local root=$work/AppDir
    local lib=$root/usr/lib share=$root/usr/share
    install_program "$root"
    mkdir -p "$lib/gio" "$share/glib-2.0/schemas" "$share/icons/Adwaita"
    install -m 755 packaging/AppRun "$root/AppRun"
    cp "data/$id.desktop" "$root/"
    cp "data/icons/256/$id.png" "$root/"
    ln -s "$id.png" "$root/.DirIcon"
    install -D -m 644 LICENSE "$share/doc/$program/LICENSE"

    # Reads SVG files, such as the icons.
    local loader=libpixbufloader-svg.so
    install -m 644 "$system/gdk-pixbuf-2.0/2.10.0/loaders/$loader" "$lib/"
    "$system/gdk-pixbuf-2.0/gdk-pixbuf-query-loaders" "$system/gdk-pixbuf-2.0/2.10.0/loaders/$loader" \
        | sed "s|^\".*/$loader\"|\"$loader\"|" >"$lib/loaders.cache"

    copy_libraries "$binary" "$lib"
    copy_libraries "$system/gdk-pixbuf-2.0/2.10.0/loaders/$loader" "$lib"
    # Finds the libraries without LD_LIBRARY_PATH, which would also affect LaTeX.
    patchelf --force-rpath --set-rpath '$ORIGIN/../lib' "$root/usr/bin/$program"
    find "$lib" -name '*.so*' -exec patchelf --force-rpath --set-rpath '$ORIGIN' {} +

    cp -r /usr/share/gtksourceview-5 "$share/"
    # GTK stops the program when it can't find what these describe.
    cp /usr/share/glib-2.0/schemas/org.g{tk.gtk4,nome.desktop}.*.xml "$share/glib-2.0/schemas/"
    glib-compile-schemas --strict "$share/glib-2.0/schemas"
    cp -r /usr/share/icons/Adwaita/{index.theme,scalable} "$share/icons/Adwaita/"

    local image=$output/${name}_${version}_amd64.AppImage
    mksquashfs "$root" "$work/files" -root-owned -noappend -no-progress -quiet -comp zstd
    cat /usr/local/lib/appimage-runtime "$work/files" >"$image"
    chmod 755 "$image"
}

desktop-file-validate "data/$id.desktop"
make_deb
make_appimage
