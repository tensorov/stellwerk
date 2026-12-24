#!/usr/bin/env bash
# accept_schema.sh — acceptance of current packet formats (N2 YAML, N1/TUI headings).
#
# Verifies that accept.sh reads:
#   - N2: frontmatter `allowed_changes`, sections `## RED` / `## Acceptance`;
#   - N1/TUI: `## files_allowed`, `## Acceptance`, absence of `## RED`;
#   - absence of `cargo test` is `NO_TEST_COMMAND`, not "accepted".
#
# Run: bash scripts/integrator/tests/accept_schema.sh
set -uo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
TMP=$(mktemp -d /tmp/accept-schema-XXXXXX)
trap 'rm -rf "$TMP"' EXIT
export STELLWERK_PLANS_DIR="$TMP/plans"
PASS=0; FAIL=0
ok()  { PASS=$((PASS+1)); printf '  \033[32mok\033[0m   %s\n' "$1"; }
bad() { FAIL=$((FAIL+1)); printf '  \033[31mFAIL\033[0m %s\n' "$1"; }
mk()  { mkdir -p "$(dirname "$1")"; printf '%s\n' "$2" > "$1"; }

# Sandbox stub: one passing and one failing test. Real product tests are not
# run — only these temporary fixtures.
S="$TMP/sb"; mkdir -p "$S/tests"
mk "$S/Cargo.toml" '[package]
name = "schema_fixture"
version = "0.0.1"
edition = "2021"'
mk "$S/tests/ok.rs" '#[test]
fn t() { assert_eq!(2 + 2, 4); }'
mk "$S/tests/broken.rs" '#[test]
fn t() { assert_eq!(1, 2); }'

accept() { "$HERE/../accept.sh" "$@" 2>&1; }

# ── N2 RED: allowed_changes + ## RED ────────────────────────────────────────
echo "N2 RED: allowed_changes and command from ## RED"
mk "$TMP/plans/N2/packet-red.md" '---
id: N2/red
milestone: N2
title: red fixture
depends_on: []
allowed_changes:
  - crates/x/src/a.rs
  - crates/x/tests/a.rs
---

# red fixture

## RED

```
cargo test --test broken
```

## Acceptance

```
cargo test --test ok
```
'
out="$(accept N2 packet-red "$S")"; rc=$?
if [ "$rc" -eq 0 ] && printf '%s' "$out" | grep -q 'RED-packet' \
   && printf '%s' "$out" | grep -q 'crates/x/src/a.rs'; then
  ok "N2 RED accepted by failure from ## RED, allowed_changes read"
else
  bad "N2 RED not accepted or allowed_changes not read (rc=$rc)"
  printf '%s\n' "$out" | sed 's/^/        /'
fi

# ── N2 GREEN: allowed_changes + ## Acceptance ───────────────────────────────
echo "N2 GREEN: allowed_changes and command from ## Acceptance"
mk "$TMP/plans/N2/packet-green.md" '---
id: N2/green
milestone: N2
title: green fixture
depends_on: []
allowed_changes:
  - crates/x/src/a.rs
---

# green fixture

## Acceptance

```
cargo test --test ok
```
'
out="$(accept N2 packet-green "$S")"; rc=$?
if [ "$rc" -eq 0 ] && printf '%s' "$out" | grep -q 'GREEN-packet' \
   && printf '%s' "$out" | grep -q 'crates/x/src/a.rs'; then
  ok "N2 GREEN accepted by ## Acceptance, allowed_changes read"
else
  bad "N2 GREEN not accepted or allowed_changes not read (rc=$rc)"
  printf '%s\n' "$out" | sed 's/^/        /'
fi

# ── N1: ## files_allowed + ## Acceptance ────────────────────────────────────
echo "N1: ## files_allowed and ## Acceptance"
mk "$TMP/plans/N1/packet-01.md" '# N1-01 — fixture

**depends_on:** []

## files_allowed

- `crates/a/src/main.rs`
- `crates/a/tests/run.rs`

## Acceptance

```sh
cargo test --test ok
```
'
out="$(accept N1 packet-01 "$S")"; rc=$?
if [ "$rc" -eq 0 ] && printf '%s' "$out" | grep -q 'GREEN-packet' \
   && printf '%s' "$out" | grep -q 'crates/a/src/main.rs'; then
  ok "N1 accepted as GREEN, files_allowed read"
else
  bad "N1 not accepted or files_allowed not read (rc=$rc)"
  printf '%s\n' "$out" | sed 's/^/        /'
fi

# ── TUI: no cargo test → NO_TEST_COMMAND ────────────────────────────────────
echo "TUI: no cargo test — NO_TEST_COMMAND, not accepted"
mk "$TMP/plans/TUI/packet-01.md" '# TUI-01 — fixture

**depends_on:** [TUI-00]

## files_allowed

- `Cargo.toml`
- `crates/stellwerk-cli/Cargo.toml`

## Acceptance

```sh
ssh example.invalid "cd ~/gits/stellwerk && cargo build --workspace --all-targets"
```
'
out="$(accept TUI packet-01 "$S")"; rc=$?
if [ "$rc" -ne 0 ] && printf '%s' "$out" | grep -q 'NO_TEST_COMMAND'; then
  ok "TUI rejected with NO_TEST_COMMAND"
else
  bad "TUI did not return NO_TEST_COMMAND or returned 0 (rc=$rc)"
  printf '%s\n' "$out" | sed 's/^/        /'
fi

# ── packet without any command → NO_TEST_COMMAND ────────────────────────────
echo "N2 without command: NO_TEST_COMMAND, not accepted"
mk "$TMP/plans/N2/packet-nocmd.md" '---
id: N2/nocmd
milestone: N2
title: no command
depends_on: []
allowed_changes:
  - crates/x/src/a.rs
---

# no command

## Acceptance

Expected: tests are green.
'
out="$(accept N2 packet-nocmd "$S")"; rc=$?
if [ "$rc" -ne 0 ] && printf '%s' "$out" | grep -q 'NO_TEST_COMMAND'; then
  ok "packet without cargo test rejected with NO_TEST_COMMAND"
else
  bad "packet without cargo test was not rejected (rc=$rc)"
  printf '%s\n' "$out" | sed 's/^/        /'
fi

# ── RED with a passing test must be rejected ────────────────────────────────
echo "N2 RED with a passing test: rejected"
mk "$TMP/plans/N2/packet-red-green.md" '---
id: N2/red-green
milestone: N2
title: red but green
depends_on: []
allowed_changes:
  - crates/x/src/a.rs
---

# red but green

## RED

```
cargo test --test ok
```
'
out="$(accept N2 packet-red-green "$S")"; rc=$?
if [ "$rc" -ne 0 ]; then
  ok "RED packet with a passing test rejected"
else
  bad "RED packet with a passing test accepted — inversion does not work"
  printf '%s\n' "$out" | sed 's/^/        /'
fi

# ── GREEN without the line 'test result: ok.' must be rejected ──────────────
echo "N2 GREEN without 'test result: ok.': rejected"
mk "$TMP/plans/N2/packet-green-noresult.md" '---
id: N2/green-noresult
milestone: N2
title: green without result line
depends_on: []
allowed_changes:
  - crates/x/src/a.rs
---

# green without result line

## Acceptance

```
cargo test --test ok -- --list
```
'
out="$(accept N2 packet-green-noresult "$S")"; rc=$?
if [ "$rc" -ne 0 ]; then
  ok "GREEN packet without 'test result: ok.' rejected"
else
  bad "GREEN packet without 'test result: ok.' accepted — acceptance is empty"
  printf '%s\n' "$out" | sed 's/^/        /'
fi

printf '\n────────────────────────────────────────\n'
printf 'passed: %d   failed: %d\n' "$PASS" "$FAIL"
[ "$FAIL" -gt 0 ] && exit 1
printf 'ACCEPT_SCHEMA_OK\n'
exit 0
