#!/usr/bin/env bash
# Install the static Linux musl stellwerk binaries from a GitHub release.
# Requires only standard Linux userland tools; it never installs rustup or cargo.
set -euo pipefail

DEFAULT_VERSION="0.0.1"
SCRIPT_PATH="${BASH_SOURCE[0]:-}"
if [ -n "$SCRIPT_PATH" ]; then
    SCRIPT_DIR="$(cd "$(dirname "$SCRIPT_PATH")" && pwd)"
    CARGO_TOML="$SCRIPT_DIR/../crates/stellwerk-cli/Cargo.toml"
    if [ -f "$CARGO_TOML" ]; then
        DETECTED_VERSION="$(awk -F'"' '/^version = / { print $2; exit }' "$CARGO_TOML")"
        [ -n "$DETECTED_VERSION" ] && DEFAULT_VERSION="$DETECTED_VERSION"
    fi
fi

VERSION="${STELLWERK_VERSION:-$DEFAULT_VERSION}"
INSTALL_DIR="${STELLWERK_INSTALL_DIR:-$HOME/.local/bin}"
BASE_URL="${STELLWERK_BASE_URL:-}"
TARGET=""

usage() {
    cat <<'USAGE'
usage: install.sh [--version VERSION] [--install-dir DIR] [--base-url URL] [--target TRIPLE]

Download the static Linux musl release for this machine, verify its SHA-256
manifest, and install `stellwerk` and `stellwerk-task`.

options:
  --version VERSION    Release version to install (default: package version)
  --install-dir DIR    Destination directory (default: $HOME/.local/bin)
  --base-url URL       Base URL or file:// directory holding release assets
  --target TRIPLE      Override host detection: x86_64-unknown-linux-musl or
                       aarch64-unknown-linux-musl
  -h, --help           Show this help
USAGE
}

fail() {
    printf 'install: %s\n' "$*" >&2
    exit 1
}

while [ "$#" -gt 0 ]; do
    case "$1" in
        --version)
            [ "$#" -ge 2 ] || { usage >&2; exit 2; }
            VERSION=$2
            shift 2
            ;;
        --install-dir)
            [ "$#" -ge 2 ] || { usage >&2; exit 2; }
            INSTALL_DIR=$2
            shift 2
            ;;
        --base-url)
            [ "$#" -ge 2 ] || { usage >&2; exit 2; }
            BASE_URL=$2
            shift 2
            ;;
        --target)
            [ "$#" -ge 2 ] || { usage >&2; exit 2; }
            TARGET=$2
            shift 2
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            usage >&2
            exit 2
            ;;
    esac
done

VERSION="${VERSION#v}"
case "$VERSION" in
    ""|*[!0-9A-Za-z._+-]*) fail "unsafe version: $VERSION" ;;
esac

OS="$(uname -s 2>/dev/null || true)"
[ "$OS" = "Linux" ] || fail "prebuilt archives are static Linux binaries only (found: ${OS:-unknown}); use Homebrew on macOS"

if [ -z "$TARGET" ]; then
    ARCH="$(uname -m 2>/dev/null || true)"
    case "$ARCH" in
        x86_64|amd64) TARGET="x86_64-unknown-linux-musl" ;;
        aarch64|arm64) TARGET="aarch64-unknown-linux-musl" ;;
        *) fail "unsupported architecture: ${ARCH:-unknown}; supported: x86_64, aarch64" ;;
    esac
fi
case "$TARGET" in
    x86_64-unknown-linux-musl|aarch64-unknown-linux-musl) ;;
    *) fail "unsupported target: $TARGET; supported: x86_64-unknown-linux-musl, aarch64-unknown-linux-musl" ;;
esac

if [ -z "$BASE_URL" ]; then
    BASE_URL="https://github.com/stellwerk-rs/stellwerk/releases/download/v${VERSION}"
fi
BASE_URL="${BASE_URL%/}"

for tool in tar sha256sum install mktemp awk; do
    command -v "$tool" >/dev/null 2>&1 || fail "missing required tool: $tool"
done
case "$BASE_URL" in
    file://*)
        command -v cp >/dev/null 2>&1 || fail "missing required tool: cp"
        ;;
    *)
        if ! command -v curl >/dev/null 2>&1 && ! command -v wget >/dev/null 2>&1; then
            fail "missing downloader: install curl or wget, then rerun"
        fi
        ;;
esac

TMP="$(mktemp -d)"
TMP_STELLWERK=""
TMP_TASK=""
cleanup() {
    if [ -n "${TMP:-}" ]; then rm -rf "$TMP"; fi
    if [ -n "${TMP_STELLWERK:-}" ]; then rm -f "$TMP_STELLWERK"; fi
    if [ -n "${TMP_TASK:-}" ]; then rm -f "$TMP_TASK"; fi
}
trap cleanup EXIT HUP INT TERM

ARCHIVE_NAME="stellwerk-${VERSION}-${TARGET}.tar.gz"
ARCHIVE_ROOT="${ARCHIVE_NAME%.tar.gz}"
ARCHIVE_URL="${BASE_URL}/${ARCHIVE_NAME}"
MANIFEST_URL="${ARCHIVE_URL}.sha256"
ARCHIVE="$TMP/$ARCHIVE_NAME"
MANIFEST="$TMP/$ARCHIVE_NAME.sha256"

download() {
    local url=$1 dest=$2
    case "$url" in
        file://*)
            local source_path="${url#file://}"
            [ -f "$source_path" ] || fail "release asset not found: $url"
            cp "$source_path" "$dest"
            return 0
            ;;
    esac
    if command -v curl >/dev/null 2>&1; then
        curl --fail --silent --show-error --location --retry 2 --output "$dest" "$url"
    else
        wget --quiet --output-document="$dest" "$url"
    fi
}

download "$MANIFEST_URL" "$MANIFEST" || fail "could not download checksum manifest: $MANIFEST_URL"
download "$ARCHIVE_URL" "$ARCHIVE" || fail "could not download release archive: $ARCHIVE_URL"

EXPECTED_LINE="$(awk 'END { if (NR != 1) exit 1; if (NF != 2) exit 1; print $0 }' "$MANIFEST")" \
    || fail "malformed checksum manifest: $MANIFEST_URL"
EXPECTED_HASH="$(printf '%s\n' "$EXPECTED_LINE" | awk '{ print $1 }')"
EXPECTED_NAME="$(printf '%s\n' "$EXPECTED_LINE" | awk '{ print $2 }')"
case "$EXPECTED_HASH" in
    *[!0-9a-fA-F]*|"") fail "malformed checksum manifest: $MANIFEST_URL" ;;
esac
[ "${#EXPECTED_HASH}" -eq 64 ] || fail "malformed checksum manifest: $MANIFEST_URL"
[ "$EXPECTED_NAME" = "$ARCHIVE_NAME" ] \
    || fail "checksum manifest names $EXPECTED_NAME, expected $ARCHIVE_NAME"
EXPECTED_HASH="$(printf '%s' "$EXPECTED_HASH" | tr 'A-F' 'a-f')"
ACTUAL_HASH="$(sha256sum "$ARCHIVE" | awk '{ print $1 }')"
[ "$ACTUAL_HASH" = "$EXPECTED_HASH" ] \
    || fail "checksum mismatch for $ARCHIVE_NAME: expected $EXPECTED_HASH, got $ACTUAL_HASH"

tar -tzf "$ARCHIVE" > "$TMP/entries" || fail "cannot read release archive: $ARCHIVE_NAME"
while IFS= read -r entry; do
    case "$entry" in
        ""|/*|..|../*|*/../*|*/..) fail "unsafe path in release archive: $entry" ;;
    esac
done < "$TMP/entries"

mkdir -p "$TMP/unpack"
tar -xzf "$ARCHIVE" -C "$TMP/unpack" || fail "cannot extract release archive: $ARCHIVE_NAME"
SRC_STELLWERK="$TMP/unpack/$ARCHIVE_ROOT/stellwerk"
SRC_TASK="$TMP/unpack/$ARCHIVE_ROOT/stellwerk-task"
for binary in "$SRC_STELLWERK" "$SRC_TASK"; do
    [ -f "$binary" ] && [ ! -L "$binary" ] || fail "release archive is missing regular file: $(basename "$binary")"
    [ -s "$binary" ] || fail "release archive contains an empty file: $(basename "$binary")"
done

mkdir -p "$INSTALL_DIR" || fail "cannot create install directory: $INSTALL_DIR"
TMP_STELLWERK="$INSTALL_DIR/.stellwerk.install.$$"
TMP_TASK="$INSTALL_DIR/.stellwerk-task.install.$$"
install -m 0755 "$SRC_STELLWERK" "$TMP_STELLWERK" || fail "cannot install stellwerk into $INSTALL_DIR"
install -m 0755 "$SRC_TASK" "$TMP_TASK" || fail "cannot install stellwerk-task into $INSTALL_DIR"
mv -f "$TMP_STELLWERK" "$INSTALL_DIR/stellwerk" || fail "cannot replace $INSTALL_DIR/stellwerk"
TMP_STELLWERK=""
mv -f "$TMP_TASK" "$INSTALL_DIR/stellwerk-task" || fail "cannot replace $INSTALL_DIR/stellwerk-task"
TMP_TASK=""

printf 'installed stellwerk %s (%s) to %s\n' "$VERSION" "$TARGET" "$INSTALL_DIR"
case ":${PATH:-}:" in
    *":$INSTALL_DIR:"*) ;;
    *) printf 'note: %s is not on PATH; add it with: export PATH="%s:$PATH"\n' "$INSTALL_DIR" "$INSTALL_DIR" ;;
esac
printf 'next: stellwerk --demo\n'
