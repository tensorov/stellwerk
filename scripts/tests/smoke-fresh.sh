#!/usr/bin/env bash
# Fresh-container smoke test for the static Linux musl release.
#
# Installs the packaged archive in anonymous, offline containers with install.sh,
# checks --version, doctor, --demo and verify, and reports install-to-verified-receipt
# TTFV. The containers have no rustup/cargo/git/Pi/token/policy. Bubblewrap is
# provided read-only from the test host because it is a documented runtime
# prerequisite and the containers are offline; nothing else is mounted.
set -euo pipefail

usage() {
    cat <<'USAGE'
usage: smoke-fresh.sh [--archive PATH] [--images "IMAGE ..."] [--require]

options:
  --archive PATH    static x86_64 musl archive (default: $STELLWERK_SMOKE_ARCHIVE,
                    then the newest dist/stellwerk-*-x86_64-unknown-linux-musl.tar.gz)
  --images LIST     space-separated container images to test
                    (default: debian:bookworm-slim archlinux:base)
  --require         fail instead of skipping when prerequisites are absent
  -h, --help        show this help

The archive's adjacent .sha256 manifest and scripts/install.sh are required.
Docker images must already be present locally; this script never pulls images.
USAGE
}

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
ARCHIVE="${STELLWERK_SMOKE_ARCHIVE:-}"
IMAGES="${STELLWERK_SMOKE_IMAGES:-debian:bookworm-slim archlinux:base}"
REQUIRE="${STELLWERK_SMOKE_REQUIRE:-0}"

while [ "$#" -gt 0 ]; do
    case "$1" in
        --archive)
            [ "$#" -ge 2 ] || { usage >&2; exit 2; }
            ARCHIVE="$2"
            shift 2
            ;;
        --images)
            [ "$#" -ge 2 ] || { usage >&2; exit 2; }
            IMAGES="$2"
            shift 2
            ;;
        --require)
            REQUIRE=1
            shift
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

skip() {
    if [ "$REQUIRE" = "1" ]; then
        printf 'FAIL: smoke-fresh: %s\n' "$*" >&2
        exit 2
    fi
    printf 'SKIP: smoke-fresh: %s\n' "$*"
    exit 0
}

if [ -z "$ARCHIVE" ]; then
    for candidate in "$ROOT"/dist/stellwerk-*-x86_64-unknown-linux-musl.tar.gz; do
        [ -f "$candidate" ] && ARCHIVE="$candidate"
    done
fi
[ -n "$ARCHIVE" ] || skip "no x86_64 musl archive (set STELLWERK_SMOKE_ARCHIVE or run scripts/package.sh --skip-build --bin-dir ... --target x86_64-unknown-linux-musl --version 0.0.1 --out dist)"
[ -f "$ARCHIVE" ] || { printf 'FAIL: smoke-fresh: archive not found: %s\n' "$ARCHIVE" >&2; exit 1; }
MANIFEST="$ARCHIVE.sha256"
[ -f "$MANIFEST" ] || { printf 'FAIL: smoke-fresh: checksum manifest not found: %s\n' "$MANIFEST" >&2; exit 1; }

ARCHIVE_NAME="$(basename "$ARCHIVE")"
case "$ARCHIVE_NAME" in
    stellwerk-*-x86_64-unknown-linux-musl.tar.gz) ;;
    *)
        printf 'FAIL: smoke-fresh: expected stellwerk-<version>-x86_64-unknown-linux-musl.tar.gz, got %s\n' "$ARCHIVE_NAME" >&2
        exit 1
        ;;
esac
VERSION="${ARCHIVE_NAME#stellwerk-}"
VERSION="${VERSION%-x86_64-unknown-linux-musl.tar.gz}"
TARGET="x86_64-unknown-linux-musl"

command -v docker >/dev/null 2>&1 || skip "docker is not available"
docker info >/dev/null 2>&1 || skip "docker daemon is not reachable"

BWRAP_BIN="$(command -v bwrap || true)"
[ -n "$BWRAP_BIN" ] || skip "bwrap is not available on the host (runtime prerequisite for the demo)"
command -v ldd >/dev/null 2>&1 || skip "ldd is not available to locate the host bwrap loader"
LOADER_PATH="$(ldd "$BWRAP_BIN" 2>/dev/null | awk '/ld-linux|ld-musl/ { if ($3 ~ /^\//) print $3; else print $1; exit }' || true)"
[ -n "$LOADER_PATH" ] || skip "cannot resolve the dynamic loader for host bwrap"
LOADER_PATH="$(readlink -f "$LOADER_PATH")"
LOADER_DIR="$(dirname "$LOADER_PATH")"
LOADER_NAME="$(basename "$LOADER_PATH")"
[ -d "$LOADER_DIR" ] || skip "host bwrap loader directory is missing: $LOADER_DIR"

TMP="$(mktemp -d)"
cleanup() {
    if [ -n "${TMP:-}" ]; then
        rm -rf "$TMP"
    fi
}
trap cleanup EXIT HUP INT TERM

mkdir -p "$TMP/bin"
cat > "$TMP/bin/bwrap" <<EOF
#!/bin/sh
exec /hostlib/$LOADER_NAME --library-path /hostlib /hostbin/bwrap "\$@"
EOF
chmod 0755 "$TMP/bin/bwrap"

IMAGE_COUNT=0
for image in $IMAGES; do
    if ! docker image inspect "$image" >/dev/null 2>&1; then
        skip "image is not present locally: $image (run docker pull $image first)"
    fi
    IMAGE_COUNT=$((IMAGE_COUNT + 1))
done
[ "$IMAGE_COUNT" -gt 0 ] || skip "no images requested"

for image in $IMAGES; do
    printf 'smoke-fresh: image=%s version=%s target=%s\n' "$image" "$VERSION" "$TARGET"
    docker run --rm --privileged --network none \
        -v "$ROOT":/src:ro \
        -v "$(dirname "$ARCHIVE")":/dist:ro \
        -v "$TMP/bin/bwrap":/usr/bin/bwrap:ro \
        -v "$BWRAP_BIN":/hostbin/bwrap:ro \
        -v "$LOADER_DIR":/hostlib:ro \
        "$image" sh -c '
set -eu
start=$(date +%s%N)
bash /src/scripts/install.sh --version "$1" --target "$2" --base-url file:///dist --install-dir /root/.local/bin
installed=$(date +%s%N)
export PATH=/root/.local/bin:$PATH
version_out=$(stellwerk --version)
version_done=$(date +%s%N)
doctor_out=$(stellwerk doctor)
doctor_done=$(date +%s%N)
demo_out=$(stellwerk --demo)
demo_done=$(date +%s%N)

printf "%s\n" "$version_out" | grep -F "stellwerk $1" >/dev/null
printf "%s\n" "$version_out" | grep -Eq "stellwerk $1 \\(git [0-9a-f]{7,64}\\)"
printf "%s\n" "$doctor_out" | grep -F "bwrap: Ok" >/dev/null
printf "%s\n" "$doctor_out" | grep -F "model: needs-model" >/dev/null
printf "%s\n" "$demo_out" | grep -F "verdict=Allow" >/dev/null
printf "%s\n" "$demo_out" | grep -F "verified=true" >/dev/null
printf "%s\n" "$demo_out" | grep -F "receipts=1" >/dev/null

task=$(printf "%s\n" "$demo_out" | awk "{for(i=1;i<=NF;i++) if(\$i ~ /^task=/){sub(/^task=/,\"\",\$i); print \$i}}")
store=$(printf "%s\n" "$demo_out" | awk "{for(i=1;i<=NF;i++) if(\$i ~ /^store=/){sub(/^store=/,\"\",\$i); print \$i}}")
[ -n "$task" ] || { echo "smoke-fresh: demo did not report a task id" >&2; exit 1; }
[ -n "$store" ] || { echo "smoke-fresh: demo did not report a store path" >&2; exit 1; }
verify_out=$(stellwerk verify --store "$store" "$task")
verify_done=$(date +%s%N)
printf "%s\n" "$verify_out" | grep -F "verified $task receipts=1" >/dev/null

awk -v a="$start" -v b="$installed" -v c="$version_done" -v d="$doctor_done" -v e="$demo_done" -v f="$verify_done" -v ver="$version_out" \
    "BEGIN { printf \"smoke-fresh: ok version=%s install_ms=%.0f version_ms=%.0f doctor_ms=%.0f demo_ms=%.0f verify_ms=%.0f ttfv_ms=%.0f\\n\", ver, (b-a)/1e6, (c-b)/1e6, (d-c)/1e6, (e-d)/1e6, (f-e)/1e6, (f-a)/1e6 }"
' smoke-fresh "$VERSION" "$TARGET"
done
