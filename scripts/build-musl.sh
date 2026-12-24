#!/usr/bin/env bash
# Build the Linux product binaries for a musl target and prove they are static.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

OUT_DIR="$REPO_ROOT/dist"
TARGET="x86_64-unknown-linux-musl"
VERSION=""

usage() {
    printf 'usage: %s [--out DIR] [--target TRIPLE] [--version VERSION]\n' "$0" >&2
}

fail() {
    printf 'build-musl: %s\n' "$*" >&2
    exit 1
}

while [ "$#" -gt 0 ]; do
    case "$1" in
        --out) [ "$#" -ge 2 ] || { usage; exit 2; }; OUT_DIR=$2; shift 2 ;;
        --target) [ "$#" -ge 2 ] || { usage; exit 2; }; TARGET=$2; shift 2 ;;
        --version) [ "$#" -ge 2 ] || { usage; exit 2; }; VERSION=$2; shift 2 ;;
        -h|--help) usage; exit 0 ;;
        *) usage; exit 2 ;;
    esac
done

case "$TARGET" in
    *-linux-musl) ;;
    *) fail "target must be a Linux musl triple, got: $TARGET" ;;
esac

TARGET_LIBDIR="$(rustc --print target-libdir --target "$TARGET" 2>/dev/null)" \
    || fail "rustc cannot resolve target $TARGET"
[ -d "$TARGET_LIBDIR" ] \
    || fail "target $TARGET is not installed (run: rustup target add $TARGET)"

cc_var="CC_${TARGET//-/_}"
cc_bin="${!cc_var:-}"
if [ -z "$cc_bin" ]; then
    default_cc="${TARGET/-unknown/}-gcc"
    host_arch="$(uname -m)"
    if command -v "$default_cc" >/dev/null 2>&1; then
        cc_bin="$default_cc"
    elif [ "${TARGET%%-*}" = "$host_arch" ] && command -v musl-gcc >/dev/null 2>&1; then
        cc_bin="musl-gcc"
    else
        fail "missing C compiler for $TARGET (looked for $default_cc and musl-gcc; set $cc_var)"
    fi
    export "$cc_var=$cc_bin"
fi
cc_command="${cc_bin%% *}"
command -v "$cc_command" >/dev/null 2>&1 \
    || fail "C compiler is not executable: $cc_bin (set $cc_var to a musl C compiler)"

STAGE_DIR="$(mktemp -d)"
trap 'rm -rf "$STAGE_DIR"' EXIT HUP INT TERM
PACKAGE_ARGS=(--out "$STAGE_DIR" --target "$TARGET")
if [ -n "$VERSION" ]; then
    PACKAGE_ARGS+=(--version "$VERSION")
fi
bash "$REPO_ROOT/scripts/package.sh" "${PACKAGE_ARGS[@]}"

for binary in stellwerk stellwerk-task; do
    path="$REPO_ROOT/target/$TARGET/release/$binary"
    [ -x "$path" ] || fail "missing built binary: $path"
    if command -v readelf >/dev/null 2>&1; then
        headers="$(readelf -l "$path")" || fail "readelf cannot inspect $path"
        case "$headers" in
            *'Requesting program interpreter'*) fail "$binary is dynamically linked" ;;
            *'Elf file type is '*) ;;
            *) fail "readelf did not recognize $binary as an ELF executable" ;;
        esac
    elif command -v file >/dev/null 2>&1; then
        kind="$(file "$path")" || fail "file cannot inspect $path"
        case "$kind" in
            *'statically linked'*) ;;
            *) fail "$binary is not statically linked" ;;
        esac
    else
        fail "readelf or file is required to verify a static binary"
    fi
done

mkdir -p "$OUT_DIR"
for artifact in "$STAGE_DIR"/*.tar.gz "$STAGE_DIR"/*.sha256; do
    [ -f "$artifact" ] || fail "package produced no archive artifacts"
    mv -f "$artifact" "$OUT_DIR/"
done
printf 'static=%s\n' "$TARGET"
