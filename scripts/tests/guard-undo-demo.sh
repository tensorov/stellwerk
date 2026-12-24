#!/usr/bin/env bash
# Acceptance demo for the user-facing `guard` / `undo` path.
# Runs without a model, network, or operator secrets.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$REPO_ROOT"

fail() {
    printf 'guard-undo-demo: FAIL: %s\n' "$*" >&2
    exit 1
}

BIN="${STELLWERK_BIN:-}"
if [ -z "$BIN" ]; then
    cargo build --quiet --locked -p stellwerk-cli --bin stellwerk
    BIN="$REPO_ROOT/target/debug/stellwerk"
fi
[ -x "$BIN" ] || fail "stellwerk binary is not executable: $BIN"

TMP="$(mktemp -d "${TMPDIR:-/tmp}/stellwerk-guard-demo.XXXXXX")"
trap 'rm -rf "$TMP"' EXIT HUP INT TERM
WS="$TMP/workspace"
STATE="$TMP/state"
mkdir -p "$WS"

printf 'before\n' > "$WS/keep.txt"
printf 'gone\n' > "$WS/gone.txt"
printf 'same bytes\n' > "$WS/old-name.txt"
cp "$WS/keep.txt" "$TMP/keep.before"
cp "$WS/gone.txt" "$TMP/gone.before"
cp "$WS/old-name.txt" "$TMP/old-name.before"

"$BIN" guard --workspace "$WS" --state-dir "$STATE" --mode warn -- \
    sh -c 'printf "after\n" > keep.txt; rm gone.txt; mv old-name.txt new-name.txt; printf "created\n" > added.txt' \
    > "$TMP/guard.out"
grep -Fq 'changed: created added.txt' "$TMP/guard.out" \
    || fail "guard output did not report the created file: $(cat "$TMP/guard.out")"
grep -Fq 'modified keep.txt' "$TMP/guard.out" \
    || fail "guard output did not report the modified file: $(cat "$TMP/guard.out")"
grep -Fq 'deleted gone.txt' "$TMP/guard.out" \
    || fail "guard output did not report the deleted file: $(cat "$TMP/guard.out")"
grep -Fq 'renamed old-name.txt -> new-name.txt' "$TMP/guard.out" \
    || fail "guard output did not report the rename: $(cat "$TMP/guard.out")"
SNAP="$(sed -n 's/^snapshot: //p' "$TMP/guard.out")"
[ -n "$SNAP" ] || fail "guard output omitted the snapshot id: $(cat "$TMP/guard.out")"
grep -Fq "undo: stellwerk undo --to $SNAP" "$TMP/guard.out" \
    || fail "guard output omitted the undo command: $(cat "$TMP/guard.out")"
[ -f "$WS/added.txt" ] || fail "guarded command did not create added.txt"
[ ! -e "$WS/gone.txt" ] || fail "guarded command did not delete gone.txt"
[ -f "$WS/new-name.txt" ] || fail "guarded command did not rename old-name.txt"

"$BIN" undo --workspace "$WS" --state-dir "$STATE" --to "$SNAP" --dry-run \
    > "$TMP/undo-dry.out"
grep -Fq 'dry-run: would restore snapshot' "$TMP/undo-dry.out" \
    || fail "undo dry-run omitted its plan: $(cat "$TMP/undo-dry.out")"
[ -f "$WS/added.txt" ] || fail "undo dry-run changed the workspace"

"$BIN" undo --workspace "$WS" --state-dir "$STATE" --to "$SNAP" \
    > "$TMP/undo.out"
grep -Fq "restored snapshot: $SNAP" "$TMP/undo.out" \
    || fail "undo output omitted the restored snapshot: $(cat "$TMP/undo.out")"
[ ! -e "$WS/added.txt" ] || fail "undo left the created file behind"
[ ! -e "$WS/new-name.txt" ] || fail "undo left the renamed destination behind"
cmp -s "$WS/keep.txt" "$TMP/keep.before" || fail "undo did not restore keep.txt"
cmp -s "$WS/gone.txt" "$TMP/gone.before" || fail "undo did not recreate gone.txt"
cmp -s "$WS/old-name.txt" "$TMP/old-name.before" || fail "undo did not restore old-name.txt"

printf 'protected\n' > "$WS/protected.txt"
rc=0
"$BIN" guard --workspace "$WS" --state-dir "$STATE" --mode block -- \
    rm -rf protected.txt > "$TMP/block.out" 2>&1 || rc=$?
[ "$rc" -eq 3 ] || fail "block mode must exit 3, got $rc: $(cat "$TMP/block.out")"
grep -Fq 'blocked: destructive command was not run' "$TMP/block.out" \
    || fail "block mode did not explain the refusal: $(cat "$TMP/block.out")"
[ -e "$WS/protected.txt" ] || fail "block mode ran the destructive command"

printf 'ask\n' > "$WS/ask.txt"
rc=0
printf 'n\n' | "$BIN" guard --workspace "$WS" --state-dir "$STATE" --mode ask -- \
    rm -rf ask.txt > "$TMP/ask-deny.out" 2>&1 || rc=$?
[ "$rc" -eq 3 ] || fail "ask deny must exit 3, got $rc: $(cat "$TMP/ask-deny.out")"
grep -Fq 'denied: destructive command was not run' "$TMP/ask-deny.out" \
    || fail "ask deny did not explain the refusal: $(cat "$TMP/ask-deny.out")"
[ -e "$WS/ask.txt" ] || fail "ask deny ran the destructive command"

printf 'y\n' | "$BIN" guard --workspace "$WS" --state-dir "$STATE" --mode ask -- \
    rm -rf ask.txt > "$TMP/ask-accept.out"
grep -Fq 'confirmed: continuing' "$TMP/ask-accept.out" \
    || fail "ask accept did not confirm the run: $(cat "$TMP/ask-accept.out")"
[ ! -e "$WS/ask.txt" ] || fail "ask accept did not run the destructive command"

printf 'ok - guard/undo demo: snapshot, diff, undo, block, ask deny/accept\n'
