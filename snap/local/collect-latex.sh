#!/bin/bash
# Puts the TeX Live of the build machine into the snap, where installing it has already made the
# formats, the lists of fonts and the settings. In the snap, the folders below are in the same
# places again, so nothing in them has to change.
#
#   collect-latex.sh <folder of the part>
set -euo pipefail

root=$1
families=$(dirname "$(readlink -f "$0")")/font-families.txt
trees=(/usr/share/texlive /usr/share/texmf /var/lib/texmf /etc/texmf)
mapfile -t packages < <(dpkg-query --show --showformat='${db:Status-Status} ${Package}\n' \
    'texlive*' 'fonts-texgyre*' biber cm-super latexmk lmodern preview-latex-style tex-common \
    tex-gyre tipa \
    2>/dev/null | sed -n 's/^installed //p')

echo "Copying TeX Live"
for tree in "${trees[@]}"; do
    rm -rf "${root:?}$tree"
    mkdir -p "$(dirname "$root$tree")"
    cp -a "$tree" "$root$tree"
done
rm -rf "$root"/usr/share/texlive/texmf-dist/{doc,source} "$root"/usr/share/texmf/{doc,source}
# Programs in Java, measurements that only other programs read, and the converter to web pages.
find "$root/usr/share/texlive/texmf-dist" -name '*.jar' -delete
rm -rf "$root"/usr/share/texlive/texmf-dist/{fonts/afm,tex4ht} "$root/usr/share/texmf/fonts/afm"

echo "Leaving out most of the extra fonts"
# They are larger than everything else together. A file stays if one of its folders is in the list.
dpkg --listfiles texlive-fonts-extra | grep '^/usr/share/texlive/texmf-dist/.*/' \
    | grep --invert-match --fixed-strings --file=<(sed 's|.*|/&/|' "$families") \
    | while IFS= read -r file; do
        if [[ -L $root$file || -f $root$file ]]; then
            printf '%s\0' "$root$file"
        fi
    done | xargs --null --no-run-if-empty rm --

echo "Replacing links to files that the snap doesn't have"
find "${trees[@]/#/$root}" -type l -print0 | while IFS= read -r -d '' link; do
    place=${link#"$root"}
    target=$(readlink -f "$place" || true)
    if [[ -n $target && -e $root$target ]]; then
        continue
    fi
    rm "$link"
    if [[ -f $target ]]; then
        cp "$target" "$link"
    fi
done
find "$root/usr/share/texlive" "$root/usr/share/texmf" -type d -empty -delete

echo "Adding the programs"
mkdir -p "$root/usr/bin"
dpkg --listfiles "${packages[@]}" | grep '^/usr/bin/.' | sort -u | while IFS= read -r program; do
    # Some are for parts that were left out.
    if [[ -e $program && -e $root$(readlink -f "$program") || ! -L $program ]]; then
        cp -a "$program" "$root$program"
    fi
done
# The base of the snap has neither Perl nor Python, so look for the ones in the snap.
grep --recursive --files-with-matches --null --max-count=1 --extended-regexp \
    '^#! ?/usr/bin/(perl|python3)' "$root/usr/bin" "$root/usr/share/texlive/texmf-dist/scripts" \
    | xargs --null sed --in-place --regexp-extended \
        -e '1s%^#! ?/usr/bin/(perl|python3) *$%#!/usr/bin/env \1%' \
        -e '1s%^#! ?/usr/bin/(perl|python3) +(.+)$%#!/usr/bin/env -S \1 \2%'

echo "Listing the files for TeX"
# TeX only finds what is in these lists, which mktexlsr can't write for another place.
for list in "$root"/usr/share/{texlive/texmf-dist,texmf}/ls-R "$root/var/lib/texmf/ls-R"; do
    folder=$(dirname "$list")
    rm -f "$list"
    {
        echo '% ls-R -- filename database for kpathsea; do not change this line.'
        cd "$folder" && ls -LRa ./
    } >"$list.new"
    mv "$list.new" "$list"
done

echo "Keeping the licences and leaving out the manuals"
for package in "${packages[@]}"; do
    copyright=$(readlink -f "/usr/share/doc/$package/copyright" || true)
    if [[ -f $copyright ]]; then
        install -D -m 644 "$copyright" "$root/usr/share/doc/$package/copyright"
    fi
done
mkdir -p "$root/usr/share/doc"
find "$root/usr/share/doc" -type f ! -name copyright -delete
rm -rf "$root"/usr/share/{info,java,lintian,man,locale}

# Its folder has the version number in its name, which the settings of the snap can't know.
for folder in "$root"/usr/share/ghostscript/[0-9]*; do
    if [[ -d $folder ]]; then
        ln -sfn "$(basename "$folder")" "$root/usr/share/ghostscript/current"
    fi
done
