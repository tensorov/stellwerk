#!/usr/bin/env bash
# Build a reproducible archive of the two product binaries.
# Output is versioned by the package version and the rustc host triple.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

OUT_DIR="$REPO_ROOT/dist"
BIN_DIR=""
BUILD_TARGET=""
VERSION=""
SKIP_BUILD=0

usage() {
    printf 'usage: %s [--out DIR] [--bin-dir DIR] [--target TRIPLE] [--version VERSION] [--skip-build]\n' "$0" >&2
}

fail() {
    printf 'package: %s\n' "$*" >&2
    exit 1
}

while [ "$#" -gt 0 ]; do
    case "$1" in
        --out) [ "$#" -ge 2 ] || { usage; exit 2; }; OUT_DIR=$2; shift 2 ;;
        --bin-dir) [ "$#" -ge 2 ] || { usage; exit 2; }; BIN_DIR=$2; shift 2 ;;
        --target) [ "$#" -ge 2 ] || { usage; exit 2; }; BUILD_TARGET=$2; shift 2 ;;
        --version) [ "$#" -ge 2 ] || { usage; exit 2; }; VERSION=$2; shift 2 ;;
        --skip-build) SKIP_BUILD=1; shift ;;
        -h|--help) usage; exit 0 ;;
        *) usage; exit 2 ;;
    esac
done

if [ -z "$VERSION" ]; then
    VERSION="$(awk -F'"' '/^version = / { print $2; exit }' crates/stellwerk-cli/Cargo.toml)"
fi
[ -n "$VERSION" ] || fail "cannot determine package version"
case "$VERSION" in
    *[!0-9A-Za-z._+-]*) fail "unsafe version: $VERSION" ;;
esac

HOST_TARGET="$(rustc -vV | awk '/^host: / { print $2 }')"
[ -n "$HOST_TARGET" ] || fail "cannot determine rustc host triple"
TARGET="${BUILD_TARGET:-$HOST_TARGET}"
case "$TARGET" in
    *[!0-9A-Za-z._-]*) fail "unsafe target triple: $TARGET" ;;
esac

if [ -z "$BIN_DIR" ]; then
    if [ -n "$BUILD_TARGET" ]; then
        BIN_DIR="$REPO_ROOT/target/$TARGET/release"
    else
        BIN_DIR="$REPO_ROOT/target/release"
    fi
fi

if [ "$SKIP_BUILD" -eq 0 ]; then
    if [ -n "$BUILD_TARGET" ]; then
        cargo build --release --locked --target "$TARGET" -p stellwerk-cli --bin stellwerk
        cargo build --release --locked --target "$TARGET" -p stellwerk-task --bin stellwerk-task
    else
        cargo build --release --locked -p stellwerk-cli --bin stellwerk
        cargo build --release --locked -p stellwerk-task --bin stellwerk-task
    fi
fi

for binary in stellwerk stellwerk-task; do
    [ -x "$BIN_DIR/$binary" ] || fail "missing binary: $BIN_DIR/$binary"
    "$BIN_DIR/$binary" --help >/dev/null || fail "$binary --help failed"
done

NAME="stellwerk-$VERSION-$TARGET"
mkdir -p "$OUT_DIR"
PKG_ROOT="$OUT_DIR/$NAME"
rm -rf "$PKG_ROOT"
mkdir -p "$PKG_ROOT"
install -m 0755 "$BIN_DIR/stellwerk" "$PKG_ROOT/stellwerk"
install -m 0755 "$BIN_DIR/stellwerk-task" "$PKG_ROOT/stellwerk-task"
printf '%s\n' "$VERSION" > "$PKG_ROOT/VERSION"

ARCHIVE="$OUT_DIR/$NAME.tar.gz"
MANIFEST="$ARCHIVE.sha256"
(
    cd "$OUT_DIR"
    tar --sort=name --mtime='UTC 2020-01-01' --owner=0 --group=0 --numeric-owner \
        -cf - "$NAME" | gzip -n > "$NAME.tar.gz"
    sha256sum "$NAME.tar.gz" > "$NAME.tar.gz.sha256"
)
printf 'archive=%s\nmanifest=%s\n' "$ARCHIVE" "$MANIFEST"
