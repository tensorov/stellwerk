#!/usr/bin/env bash
# Render the Homebrew formula from release archive checksums.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TEMPLATE="$REPO_ROOT/packaging/homebrew/stellwerk.rb.tmpl"
OUT=""
VERSION=""
SHA_MACOS_ARM=""
SHA_MACOS_INTEL=""
SHA_LINUX_INTEL=""

usage() {
    printf '%s\n' \
        "usage: $0 --version VERSION [--out PATH]" \
        "          --sha256-macos-arm SHA256 --sha256-macos-intel SHA256" \
        "          --sha256-linux-intel SHA256" >&2
}

fail() {
    printf 'render-brew-formula: %s\n' "$*" >&2
    exit 1
}

while [ "$#" -gt 0 ]; do
    case "$1" in
        --version) [ "$#" -ge 2 ] || { usage; exit 2; }; VERSION=$2; shift 2 ;;
        --out) [ "$#" -ge 2 ] || { usage; exit 2; }; OUT=$2; shift 2 ;;
        --sha256-macos-arm) [ "$#" -ge 2 ] || { usage; exit 2; }; SHA_MACOS_ARM=$2; shift 2 ;;
        --sha256-macos-intel) [ "$#" -ge 2 ] || { usage; exit 2; }; SHA_MACOS_INTEL=$2; shift 2 ;;
        --sha256-linux-intel) [ "$#" -ge 2 ] || { usage; exit 2; }; SHA_LINUX_INTEL=$2; shift 2 ;;
        -h|--help) usage; exit 0 ;;
        *) usage; exit 2 ;;
    esac
done

case "$VERSION" in
    ''|*[!0-9A-Za-z._+-]*) fail "unsafe or missing version: $VERSION" ;;
esac
for value in "$SHA_MACOS_ARM" "$SHA_MACOS_INTEL" "$SHA_LINUX_INTEL"; do
    case "$value" in
        *[!0-9A-Fa-f]*|'') fail "checksum must be 64 hexadecimal characters: $value" ;;
    esac
    [ "${#value}" -eq 64 ] || fail "checksum must be 64 hexadecimal characters: $value"
done
[ -f "$TEMPLATE" ] || fail "missing template: $TEMPLATE"

rendered="$(sed \
    -e "s|__VERSION__|$VERSION|g" \
    -e "s|__SHA256_MACOS_ARM__|$SHA_MACOS_ARM|g" \
    -e "s|__SHA256_MACOS_INTEL__|$SHA_MACOS_INTEL|g" \
    -e "s|__SHA256_LINUX_INTEL__|$SHA_LINUX_INTEL|g" \
    "$TEMPLATE")"

case "$rendered" in
    *__*__*) fail "unresolved placeholder in rendered formula" ;;
esac

if [ -n "$OUT" ]; then
    mkdir -p "$(dirname "$OUT")"
    printf '%s\n' "$rendered" > "$OUT"
    printf 'formula=%s\n' "$OUT"
else
    printf '%s\n' "$rendered"
fi
