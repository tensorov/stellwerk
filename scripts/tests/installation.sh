#!/usr/bin/env bash
# Verify installation assets: musl entrypoint, target-aware packages, Homebrew
# rendering, and the GHCR release image definition.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$REPO_ROOT"

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT HUP INT TERM

fail() {
    printf 'FAIL: %s\n' "$*" >&2
    exit 1
}

pass() {
    printf 'ok - %s\n' "$*"
}

BIN="$TMP/bin"
OUT="$TMP/out"
mkdir -p "$BIN" "$OUT"
for binary in stellwerk stellwerk-task; do
    printf '#!/bin/sh\nexit 0\n' > "$BIN/$binary"
    chmod +x "$BIN/$binary"
done

bash scripts/package.sh --skip-build --bin-dir "$BIN" --out "$OUT" \
    --version 1.2.3 --target x86_64-unknown-linux-musl > "$TMP/package.log"
ARCHIVE="$OUT/stellwerk-1.2.3-x86_64-unknown-linux-musl.tar.gz"
[ -f "$ARCHIVE" ] || fail "targeted package archive missing"
[ -f "$ARCHIVE.sha256" ] || fail "targeted package manifest missing"
( cd "$OUT" && sha256sum -c "$(basename "$ARCHIVE").sha256" >/dev/null ) \
    || fail "targeted package manifest does not verify"
tar -tzf "$ARCHIVE" | grep -q '/stellwerk$' || fail "targeted archive lacks stellwerk"
tar -tzf "$ARCHIVE" | grep -q '/stellwerk-task$' || fail "targeted archive lacks stellwerk-task"
pass "package --target names and hashes a musl archive"

INSTALL_DIR="$TMP/install/bin"
INSTALL_LOG="$TMP/install.log"
bash scripts/install.sh --version 1.2.3 --target x86_64-unknown-linux-musl \
    --base-url "file://$OUT" --install-dir "$INSTALL_DIR" > "$INSTALL_LOG"
[ -x "$INSTALL_DIR/stellwerk" ] || fail "install.sh did not install stellwerk"
[ -x "$INSTALL_DIR/stellwerk-task" ] || fail "install.sh did not install stellwerk-task"
cmp -s "$INSTALL_DIR/stellwerk" "$BIN/stellwerk" \
    || fail "install.sh changed the stellwerk binary"
cmp -s "$INSTALL_DIR/stellwerk-task" "$BIN/stellwerk-task" \
    || fail "install.sh changed the stellwerk-task binary"
grep -qF 'installed stellwerk 1.2.3 (x86_64-unknown-linux-musl)' "$INSTALL_LOG" \
    || fail "install.sh did not print the installed version"
grep -qF 'next: stellwerk --demo' "$INSTALL_LOG" \
    || fail "install.sh omitted the first-run next step"
if grep -qE '^(curl|wget).*install\.sh' scripts/install.sh; then
    fail "install.sh unexpectedly wraps a network installer"
fi
if grep -v '^[[:space:]]*#' scripts/install.sh | grep -qF 'rustup'; then
    fail "install.sh must not depend on rustup"
fi
pass "install.sh verifies and installs both musl binaries and prints the next step"

ARCHBIN="$TMP/archbin-x86"
mkdir -p "$ARCHBIN"
cat > "$ARCHBIN/uname" <<'EOF'
#!/usr/bin/env bash
if [ "${1:-}" = "-m" ]; then
    printf 'x86_64\n'
    exit 0
fi
if [ "${1:-}" = "-s" ]; then
    printf 'Linux\n'
    exit 0
fi
exec /usr/bin/uname "$@"
EOF
chmod +x "$ARCHBIN/uname"
AUTO_INSTALL="$TMP/auto-install/bin"
PATH="$ARCHBIN:$PATH" bash scripts/install.sh --version 1.2.3 \
    --base-url "file://$OUT" --install-dir "$AUTO_INSTALL" > "$TMP/install-auto.log"
[ -x "$AUTO_INSTALL/stellwerk" ] || fail "install.sh did not auto-detect x86_64"
grep -qF 'x86_64-unknown-linux-musl' "$TMP/install-auto.log" \
    || fail "install.sh did not report the detected target"
pass "install.sh auto-detects Linux x86_64"

ARCHBIN_BAD="$TMP/archbin-bad"
mkdir -p "$ARCHBIN_BAD"
cat > "$ARCHBIN_BAD/uname" <<'EOF'
#!/usr/bin/env bash
if [ "${1:-}" = "-m" ]; then
    printf 'riscv64\n'
    exit 0
fi
if [ "${1:-}" = "-s" ]; then
    printf 'Linux\n'
    exit 0
fi
exec /usr/bin/uname "$@"
EOF
chmod +x "$ARCHBIN_BAD/uname"
if PATH="$ARCHBIN_BAD:$PATH" bash scripts/install.sh --version 1.2.3 \
    --base-url "file://$OUT" --install-dir "$TMP/bad-arch-install" \
    > "$TMP/install-bad-arch.log" 2>&1; then
    fail "install.sh accepted an unsupported architecture"
fi
grep -qF 'unsupported architecture: riscv64' "$TMP/install-bad-arch.log" \
    || fail "unsupported architecture error was not explicit: $(cat "$TMP/install-bad-arch.log")"
pass "install.sh fails closed on an unsupported architecture"

TAMPER="$TMP/tamper"
mkdir -p "$TAMPER"
cp "$ARCHIVE" "$TAMPER/"
printf '%064d  %s\n' 0 "$(basename "$ARCHIVE")" > "$TAMPER/$(basename "$ARCHIVE").sha256"
BAD_INSTALL="$TMP/bad-checksum-install/bin"
if bash scripts/install.sh --version 1.2.3 --target x86_64-unknown-linux-musl \
    --base-url "file://$TAMPER" --install-dir "$BAD_INSTALL" \
    > "$TMP/install-bad-checksum.log" 2>&1; then
    fail "install.sh accepted a checksum mismatch"
fi
grep -qF 'checksum mismatch' "$TMP/install-bad-checksum.log" \
    || fail "checksum mismatch error was not explicit: $(cat "$TMP/install-bad-checksum.log")"
[ ! -e "$BAD_INSTALL/stellwerk" ] || fail "install.sh installed a binary after a checksum mismatch"
pass "install.sh fails closed on a checksum mismatch"

MISSING="$TMP/missing-asset"
MISSROOT="$TMP/missing-root"
MISSNAME="stellwerk-1.2.3-x86_64-unknown-linux-musl"
mkdir -p "$MISSING" "$MISSROOT/$MISSNAME"
cp "$BIN/stellwerk" "$MISSROOT/$MISSNAME/stellwerk"
tar -czf "$MISSING/$MISSNAME.tar.gz" -C "$MISSROOT" "$MISSNAME"
( cd "$MISSING" && sha256sum "$MISSNAME.tar.gz" > "$MISSNAME.tar.gz.sha256" )
MISSING_INSTALL="$TMP/missing-install/bin"
if bash scripts/install.sh --version 1.2.3 --target x86_64-unknown-linux-musl \
    --base-url "file://$MISSING" --install-dir "$MISSING_INSTALL" \
    > "$TMP/install-missing.log" 2>&1; then
    fail "install.sh accepted an archive missing stellwerk-task"
fi
grep -qF 'missing regular file: stellwerk-task' "$TMP/install-missing.log" \
    || fail "missing archive member error was not explicit: $(cat "$TMP/install-missing.log")"
[ ! -e "$MISSING_INSTALL/stellwerk" ] || fail "install.sh installed from an incomplete archive"
pass "install.sh fails closed on an incomplete archive"

if bash scripts/package.sh --skip-build --bin-dir "$BIN" --out "$OUT" \
    --version 1.2.3 --target 'bad target' > "$TMP/bad-target.log" 2>&1; then
    fail "unsafe target triple was accepted"
fi
grep -qF 'unsafe target triple' "$TMP/bad-target.log" \
    || fail "unsafe target error was not explicit: $(cat "$TMP/bad-target.log")"
pass "package rejects an unsafe target triple"

if bash scripts/build-musl.sh --target x86_64-unknown-linux-gnu \
    --out "$TMP/musl" > "$TMP/non-musl.log" 2>&1; then
    fail "build-musl accepted a non-musl target"
fi
grep -qF 'Linux musl triple' "$TMP/non-musl.log" \
    || fail "non-musl error was not explicit: $(cat "$TMP/non-musl.log")"
pass "build-musl rejects a non-musl target"

FAKEBIN="$TMP/fakebin"
FAKELIB="$TMP/fakelib"
mkdir -p "$FAKEBIN" "$FAKELIB"
cat > "$FAKEBIN/uname" <<'EOF'
#!/usr/bin/env bash
if [ "${1:-}" = "-m" ]; then
    printf 'aarch64\n'
    exit 0
fi
exec /usr/bin/uname "$@"
EOF
cat > "$FAKEBIN/rustc" <<'EOF'
#!/usr/bin/env bash
if [ "${1:-}" = "--print" ] && [ "${2:-}" = "target-libdir" ]; then
    printf '%s\n' "$FAKE_TARGET_LIBDIR"
    exit 0
fi
exit 1
EOF
cat > "$FAKEBIN/musl-gcc" <<'EOF'
#!/usr/bin/env bash
exit 0
EOF
chmod +x "$FAKEBIN/uname" "$FAKEBIN/rustc" "$FAKEBIN/musl-gcc"
if FAKE_TARGET_LIBDIR="$FAKELIB" PATH="$FAKEBIN:$PATH" \
    bash scripts/build-musl.sh --target aarch64-unknown-linux-musl \
        --out "$TMP/musl-arm" > "$TMP/musl-arm.log" 2>&1; then
    fail "build-musl succeeded with a fake compilers and no built binaries"
fi
if grep -qF 'missing C compiler' "$TMP/musl-arm.log"; then
    fail "build-musl did not fall back to musl-gcc on a native arm64 host"
fi
pass "build-musl falls back to musl-gcc for a native arm64 target"

sha_of() {
    printf '%s' "$1" | sha256sum | awk '{print $1}'
}
SHA_MAC_ARM="$(sha_of 'macos-arm')"
SHA_MAC_INTEL="$(sha_of 'macos-intel')"
SHA_LINUX="$(sha_of 'linux-musl')"
FORMULA="$TMP/stellwerk.rb"
bash scripts/render-brew-formula.sh --version 1.2.3 --out "$FORMULA" \
    --sha256-macos-arm "$SHA_MAC_ARM" \
    --sha256-macos-intel "$SHA_MAC_INTEL" \
    --sha256-linux-intel "$SHA_LINUX" > "$TMP/formula.log"
[ -f "$FORMULA" ] || fail "formula was not written"
grep -qF 'version "1.2.3"' "$FORMULA" || fail "formula version missing"
grep -qF 'license "Apache-2.0"' "$FORMULA" || fail "formula license missing"
grep -qF "stellwerk-1.2.3-aarch64-apple-darwin.tar.gz" "$FORMULA" \
    || fail "formula arm macOS archive missing"
grep -qF "stellwerk-1.2.3-x86_64-apple-darwin.tar.gz" "$FORMULA" \
    || fail "formula Intel macOS archive missing"
grep -qF "stellwerk-1.2.3-x86_64-unknown-linux-musl.tar.gz" "$FORMULA" \
    || fail "formula musl Linux archive missing"
grep -qF "$SHA_MAC_ARM" "$FORMULA" || fail "formula arm checksum missing"
grep -qF "$SHA_MAC_INTEL" "$FORMULA" || fail "formula Intel macOS checksum missing"
grep -qF "$SHA_LINUX" "$FORMULA" || fail "formula Linux checksum missing"
if grep -q '__' "$FORMULA"; then
    fail "formula contains an unresolved placeholder"
fi
pass "Homebrew formula renders versions, licenses, URLs, and checksums"

if bash scripts/render-brew-formula.sh --version 1.2.3 --out "$TMP/incomplete.rb" \
    --sha256-macos-arm "$SHA_MAC_ARM" \
    --sha256-macos-intel "$SHA_MAC_INTEL" > "$TMP/render-missing.log" 2>&1; then
    fail "formula rendered without a Linux checksum"
fi
grep -qF 'checksum must be' "$TMP/render-missing.log" \
    || fail "missing checksum error was not explicit: $(cat "$TMP/render-missing.log")"
pass "formula rendering fails closed on a missing checksum"

grep -qF 'FROM scratch' Dockerfile || fail "Dockerfile lacks scratch runtime"
grep -qF 'x86_64-unknown-linux-musl' Dockerfile \
    || fail "Dockerfile does not build the musl target"
grep -qF '/usr/local/bin/stellwerk-task' Dockerfile \
    || fail "Dockerfile omits stellwerk-task"
grep -qF 'ca-certificates.crt' Dockerfile || fail "Dockerfile omits CA roots"
grep -qF 'ghcr.io/' .github/workflows/release.yml \
    || fail "release workflow does not publish to GHCR"
grep -qF 'render-brew-formula.sh' .github/workflows/release.yml \
    || fail "release workflow does not render the formula"
grep -qF 'musl-tools' .github/workflows/release.yml \
    || fail "release workflow does not install the musl C toolchain"
grep -qF 'build-musl.sh' .github/workflows/release.yml \
    || fail "release workflow does not verify the static Linux build"
grep -qF 'x86_64-unknown-linux-musl' .github/workflows/release.yml \
    || fail "release workflow does not build x86_64 musl"
grep -qF 'aarch64-unknown-linux-musl' .github/workflows/release.yml \
    || fail "release workflow does not build aarch64 musl"
grep -qF 'ubuntu-24.04-arm' .github/workflows/release.yml \
    || fail "release workflow does not use an arm64 runner for aarch64 musl"
grep -qF 'dist/*.sha256' .github/workflows/release.yml \
    || fail "release workflow does not upload or download sha256 manifests"
pass "Dockerfile and release workflow cover musl, GHCR, and Homebrew"

printf 'ALL INSTALLATION TESTS PASSED\n'
