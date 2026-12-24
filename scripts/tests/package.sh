#!/usr/bin/env bash
# F-01: the package script must build both binaries, emit a verifiable
# manifest, be reproducible, and fail closed when a binary is absent.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$REPO_ROOT"

PACKAGE="$REPO_ROOT/scripts/package.sh"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT HUP INT TERM

fail() {
    printf 'FAIL: %s\n' "$*" >&2
    exit 1
}

pass() {
    printf 'ok - %s\n' "$*"
}

# First run builds release binaries and produces the archive + manifest.
OUT1="$TMP/out1"
bash "$PACKAGE" --out "$OUT1" --version 0.0.1 > "$TMP/first.log"
ARCHIVE1="$(find "$OUT1" -maxdepth 1 -name 'stellwerk-0.0.1-*.tar.gz' -print -quit)"
MANIFEST1="$(find "$OUT1" -maxdepth 1 -name 'stellwerk-0.0.1-*.tar.gz.sha256' -print -quit)"
[ -n "$ARCHIVE1" ] || fail "first run produced no archive"
[ -n "$MANIFEST1" ] || fail "first run produced no manifest"
[ -x "$REPO_ROOT/target/release/stellwerk" ] || fail "release stellwerk binary missing"
[ -x "$REPO_ROOT/target/release/stellwerk-task" ] || fail "release stellwerk-task binary missing"
pass "first run builds both binaries and writes archive + manifest"

# The manifest must verify from the directory where it was written.
( cd "$OUT1" && sha256sum -c "$(basename "$MANIFEST1")" >/dev/null ) \
    || fail "manifest does not verify"
pass "sha256 manifest verifies"

# The archive must contain both binaries and they must answer --help.
EXTRACT="$TMP/extract"
mkdir -p "$EXTRACT"
tar -xzf "$ARCHIVE1" -C "$EXTRACT"
PKG="$(find "$EXTRACT" -mindepth 1 -maxdepth 1 -type d -print -quit)"
[ -x "$PKG/stellwerk" ] || fail "archive lacks stellwerk"
[ -x "$PKG/stellwerk-task" ] || fail "archive lacks stellwerk-task"
[ "$(cat "$PKG/VERSION")" = "0.0.1" ] || fail "archive VERSION mismatch"
"$PKG/stellwerk" --help >/dev/null || fail "archived stellwerk --help failed"
"$PKG/stellwerk-task" --help >/dev/null || fail "archived stellwerk-task --help failed"
pass "archive contains both runnable binaries and VERSION"

# A second package of the same binaries must be byte-for-byte identical.
OUT2="$TMP/out2"
bash "$PACKAGE" --out "$OUT2" --version 0.0.1 --skip-build > "$TMP/second.log"
ARCHIVE2="$(find "$OUT2" -maxdepth 1 -name 'stellwerk-0.0.1-*.tar.gz' -print -quit)"
[ -n "$ARCHIVE2" ] || fail "second run produced no archive"
cmp -s "$ARCHIVE1" "$ARCHIVE2" || fail "archive is not reproducible"
pass "packaging twice produces the same archive bytes"

# Missing second binary must fail before creating an archive.
BIN="$TMP/bin"
mkdir -p "$BIN"
cp "$REPO_ROOT/target/release/stellwerk" "$BIN/stellwerk"
if bash "$PACKAGE" --out "$TMP/missing" --version 0.0.1 --skip-build --bin-dir "$BIN" \
    > "$TMP/missing.log" 2>&1; then
    fail "missing stellwerk-task was accepted"
fi
grep -qF "missing binary: $BIN/stellwerk-task" "$TMP/missing.log" \
    || fail "missing binary was not named: $(cat "$TMP/missing.log")"
pass "missing binary fails closed with its path"

for iteration in $(seq 1 25); do
    bash "$PACKAGE" --out "$TMP/repeat" --version 0.0.1 --skip-build > "$TMP/repeat.log" 2>&1 \
        || fail "repeated packaging failed on iteration $iteration: $(cat "$TMP/repeat.log")"
done
pass "repeated packaging does not fail on the rustc pipe"

printf 'ALL PACKAGE TESTS PASSED\n'
