#!/bin/bash
# Installs TexDesk, or updates it. Your projects and settings stay as they are.
#
#   ./install.sh           installs the package in target/packages, and builds it if there is none
#   ./install.sh --build   builds the package from the current source first (needs Docker)
#
# On Ubuntu, Debian and similar this installs the .deb, which asks for your password. Elsewhere it
# puts the AppImage in your home folder, without needing any rights.
set -euo pipefail
cd "$(dirname "$(readlink -f "$0")")"

id=dev.texdesk.editor

fail() {
    echo "install.sh: $*" >&2
    exit 1
}

build=no
case "${1:-}" in
    "") ;;
    --build) build=yes ;;
    *) fail "unknown option $1. Use ./install.sh or ./install.sh --build" ;;
esac

[[ $(uname -s) == Linux && $(uname -m) == x86_64 ]] \
    || fail "the packages are only for Linux on 64-bit Intel and AMD computers."

version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)
package=target/packages/TexDesk_${version}_amd64
if command -v apt-get >/dev/null && command -v dpkg >/dev/null; then
    package+=.deb
else
    package+=.AppImage
fi

if [[ $build == yes || ! -f $package ]]; then
    command -v docker >/dev/null \
        || fail "$package has to be built first, which needs Docker."
    echo "Building TexDesk $version. The first time, this takes a while."
    packaging/build.sh
fi

echo "Installing TexDesk $version"
if [[ $package == *.deb ]]; then
    as_root=()
    if [[ $EUID -ne 0 ]]; then
        command -v sudo >/dev/null || fail "sudo is missing. Run this script as root instead."
        as_root=(sudo)
    fi
    "${as_root[@]}" apt-get install "./$package"
else
    [[ $EUID -ne 0 ]] || fail "run this without sudo. It installs into your own home folder."
    share=${XDG_DATA_HOME:-$HOME/.local/share}
    program=$HOME/.local/bin/texdesk
    install -D -m 755 "$package" "$program"
    for size in 32 128 256 512; do
        install -D -m 644 "data/icons/$size/$id.png" \
            "$share/icons/hicolor/${size}x$size/apps/$id.png"
    done
    # The full path, as not every system looks for programs in this folder.
    mkdir -p "$share/applications"
    while IFS= read -r line; do
        case $line in
            Exec=*) printf 'Exec="%s"\n' "$program" ;;
            TryExec=*) ;;
            *) printf '%s\n' "$line" ;;
        esac
    done <"data/$id.desktop" >"$share/applications/$id.desktop"
fi

echo
echo "TexDesk $version is installed. Start it from the application menu."
if pgrep -x texdesk >/dev/null 2>&1; then
    echo "An older TexDesk is still open. Close it first to get the new version."
fi
if ! command -v latexmk >/dev/null; then
    echo "LaTeX isn't installed yet. README.md has the command for your system."
fi
