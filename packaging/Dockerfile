# The system that the packages are built on. Programs only run on systems at least as new as the
# one they were built on, so this is an old one on purpose.
FROM ubuntu:22.04

ENV DEBIAN_FRONTEND=noninteractive
RUN apt-get update && apt-get install -y --no-install-recommends \
    build-essential ca-certificates desktop-file-utils libglib2.0-bin patchelf pkg-config \
    libadwaita-1-dev libgtk-4-dev libgtksourceview-5-dev libpoppler-glib-dev \
    adwaita-icon-theme librsvg2-common squashfs-tools \
    && rm -rf /var/lib/apt/lists/*

COPY --from=rust:1-slim-bookworm /usr/local/rustup /usr/local/rustup
COPY --from=rust:1-slim-bookworm /usr/local/cargo /usr/local/cargo

# The small program at the start of every AppImage, which mounts the rest of the file and runs it.
ADD --checksum=sha256:2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d \
    --chmod=644 \
    https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-x86_64 \
    /usr/local/lib/appimage-runtime

ENV RUSTUP_HOME=/usr/local/rustup \
    PATH=/usr/local/cargo/bin:/usr/local/bin:/usr/bin:/bin
WORKDIR /project
