# Build environment for both platforms (Windows is cross-compiled with MinGW).
# Debian bookworm: the Linux binaries need at least glibc 2.36.
FROM rust:1.94-bookworm
RUN apt-get update \
 && apt-get install -y --no-install-recommends gcc-mingw-w64-x86-64 binutils-mingw-w64-x86-64 nsis zip \
 && rm -rf /var/lib/apt/lists/* \
 && rustup target add x86_64-pc-windows-gnu
