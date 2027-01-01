#!/bin/sh
# Builds the .deb and the AppImage in a container, so that they also run on older systems.
# Needs Docker. The packages end up in target/packages.
set -eu
cd "$(dirname "$0")/.."

image=texdesk-packaging
docker build --tag "$image" packaging

# Everything the build downloads is kept in target, for the next time.
mkdir -p target/packages/build/home
docker run --rm --init \
    --user "$(id -u):$(id -g)" \
    --volume "$PWD:/project" \
    --env HOME=/project/target/packages/build/home \
    --env CARGO_HOME=/project/target/packages/build/cargo \
    --env CARGO_TARGET_DIR=/project/target/packages/build \
    "$image" sh -c 'cargo build --release --locked && packaging/pack.sh'

echo
echo "Done:"
ls -1 target/packages/*.deb target/packages/*.AppImage
