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

echo "Replacing links that lead out of the snap"
find "${trees[@]/#/$root}" -type l -print0 | while IFS= read -r -d '' link; do
    place=${link#"$root"}
    target=$(readlink -f "$place" || true)
    if [[ -n $target && -e $root$target ]]; then
        # The store only accepts links that stay inside the snap, also when it isn't running.
        direct=$(readlink "$link")
        if [[ $direct == /* ]]; then
            ln -sfn "$(realpath --no-symlinks --canonicalize-missing \
                --relative-to="$(dirname "$place")" "$direct")" "$link"
        fi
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
    target=$(readlink -f "$program" || true)
    if [[ ! -L $program ]]; then
        cp -a "$program" "$root$program"
    # Some are for parts that were left out.
    elif [[ -n $target && -e $root$target ]]; then
        ln -sf "$(realpath --relative-to=/usr/bin "$target")" "$root$program"
    fi
done
# No package has these links, because the system makes them where it offers a choice: bibtex is one.
find /usr/bin -lname '/etc/alternatives/*' | while IFS= read -r program; do
    target=$(readlink -f "$program" || true)
    if [[ -n $target && ! -e $root$program && -e $root$target ]]; then
        ln -sf "$(realpath --relative-to=/usr/bin "$target")" "$root$program"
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

echo "Moving the parts of Perl and Python that are libraries"
# While packing, snapcraft removes every library that is in the same place in the GNOME runtime. For
# these that breaks the programs, because they don't look for them there. So use another place, which
# the settings in snapcraft.yaml name.
mkdir -p "$root/usr/lib/latex"
mv "$root"/usr/lib/x86_64-linux-gnu/perl{,5,-base} "$root"/usr/lib/python3*/lib-dynload \
    "$root/usr/lib/latex/"
