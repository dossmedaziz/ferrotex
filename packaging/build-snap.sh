#!/bin/sh
# Builds the snap in a container of its own. Needs snapcraft and LXD. The first time takes long,
# because it downloads TeX Live. The snap ends up in target/packages.
set -eu
cd "$(dirname "$0")/.."

# Snapcraft copies everything in its folder, and target alone has several GB. So it gets a folder
# with only the source, which has to stay the same one for it to find its container again.
source=target/snap/source
mkdir -p "$source" target/packages
git ls-files --cached --others --exclude-standard | while IFS= read -r file; do
    if [ -e "$file" ]; then printf '%s\n' "$file"; fi
done >target/snap/files
rsync --archive --prune-empty-dirs --delete --delete-excluded \
    --include='*/' --include-from=target/snap/files --exclude='*' ./ "$source/"

packages=$PWD/target/packages
cd "$source"
snapcraft pack --output "$packages/" "$@"
