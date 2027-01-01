#!/bin/sh
# Builds the snap in a container of its own. Needs snapcraft and LXD. The first time takes long,
# because it downloads TeX Live. The snap ends up in target/packages.
set -eu
cd "$(dirname "$0")/.."

version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)
if ! grep -q "^version: \"$version\"" snap/snapcraft.yaml; then
    echo "Cargo.toml has version $version, and snap/snapcraft.yaml another one." >&2
    exit 1
fi

# Snapcraft copies everything in its folder, and target alone has several GB. So it gets a folder
# with only the source, which has to stay the same one for it to find its container again.
source=target/snap/source
mkdir -p "$source" target/packages
git ls-files --cached --others --exclude-standard | while IFS= read -r file; do
    if [ -e "$file" ]; then printf '/%s\n' "$file"; fi
done >target/snap/files
rsync --archive --prune-empty-dirs --delete --delete-excluded --exclude=/target/ --exclude=/.git/ \
    --include='*/' --include-from=target/snap/files --exclude='*' ./ "$source/"

# Snapcraft only writes the snap inside its folder.
rm -f "$source"/*.snap
(cd "$source" && snapcraft pack "$@")
mv "$source"/*.snap target/packages/
ls -lh target/packages/*.snap
