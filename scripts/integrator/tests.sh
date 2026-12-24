#!/usr/bin/env bash
# tests.sh — tests for three real harness acceptance failures (session #2).
# Launch: scripts/integrator/tests.sh
set -uo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$HERE/../.." && pwd)"
TMP=$(mktemp -d /tmp/accept-tests-XXXXXX)
trap 'rm -rf "$TMP"' EXIT
export STELLWERK_PLANS_DIR="$TMP/plans"
PASS=0; FAIL=0
ok()  { PASS=$((PASS+1)); printf '  \033[32mok\033[0m   %s\n' "$1"; }
bad() { FAIL=$((FAIL+1)); printf '  \033[31mFAIL\033[0m %s\n' "$1"; }
mk()  { mkdir -p "$(dirname "$1")"; printf '%s\n' "$2" > "$1"; }

# Sandbox-blocker: Cargo.toml is empty, one green test.
S="$TMP/sb"; mkdir -p "$S/tests"
mk "$S/Cargo.toml" '[package]
name = "x"
version = "0.0.1"
edition = "2021"'
mk "$S/tests/ok.rs" '#[test]
fn t() { assert_eq!(2+2, 4); }'
mk "$S/tests/broken.rs" '#[test]
fn t() { assert_eq!(1, 2); }'

# ── error 1: milestone is set ───────────────────────────────────────────────
# Check that a package from ANOTHER milestone is not taken via an incorrect path:
# accept.sh must read test: from the directory of the passed milestone.
echo "error 1: milestone is set by a parameter, not a constant"
M1="$TMP/plans/M1"; M2="$TMP/plans/M2"
PL="$TMP/plans/M1"; PL2="$TMP/plans/M2"
mkdir -p "$M1" "$M2"
mk "$PL/packet-01.md" '# packet-01
test: cargo test --test definitely_missing_target
acceptance: -> exit 0'
mk "$PL2/packet-01.md" '# packet-01
test: cargo test --test ok
acceptance: -> exit 0'
if "$HERE/accept.sh" M2 packet-01 "$S" >/dev/null 2>&1; then
  ok "Package acceptance M2 passes with its test:"
else
  bad "Package acceptance M2 failed"
fi
# With the same sandbox, but as a M1 packet (non-existent target) — it must fail.
if "$HERE/accept.sh" M1 packet-01 "$S" >/dev/null 2>&1; then
  bad "M1 packet with non-existent target passed — has the milestone been replaced?"
else
  ok "A foreign milestone gives a refusal, not a foreign result"
fi

# ── miss 2: one criterion on RED and GREEN ───────────────────────────────────
echo "miss 2: RED and GREEN have different criteria"
mk "$PL/packet-02.md" '# packet-02
goal: Implement predicate
test: cargo test --test ok
acceptance: -> 1 passed; 0 failed'
if "$HERE/accept.sh" M1 packet-02 "$S" >/dev/null 2>&1; then
  ok "GREEN-packet with green test accepted"
else
  bad "GREEN-packet rejected"
fi
mk "$PL/packet-03.md" '# packet-03
goal: RED-packet, specification
test: cargo test --test broken
acceptance: test should fail (expected failure)'
if "$HERE/accept.sh" M1 packet-03 "$S" >/dev/null 2>&1; then
  ok "RED-packet with failing test accepted under inverted criterion"
else
  bad "RED-packet rejected: criterion not inverted"
fi
# RED-packet with GREEN test must be rejected (acceptance is not inverted).
mk "$PL/packet-04.md" '# packet-04
goal: RED-packet, specification
test: cargo test --test ok
acceptance: -> exit 0'
if "$HERE/accept.sh" M1 packet-04 "$S" >/dev/null 2>&1; then
  bad "RED packet with green test accepted — criterion not inverted"
else
  ok "RED packet with green test rejected (inversion works)"
fi

# ── error 3: file limit not checked ────────────────────────────────────
echo "packet 3: file limit checked, limit_waiver considered"
MANY="$TMP/sb2"; mkdir -p "$MANY"
mk "$MANY/Cargo.toml" '[package]
name = "y"
version = "0.0.1"
edition = "2021"'
for i in 1 2 3 4 5; do mk "$MANY/f$i.rs" "// file $i"; done
mk "$MANY/tests/ok.rs" '#[test]
fn t() { assert_eq!(2+2, 4); }' 
mkdir -p "$MANY.run"
{ echo '--- a/f1.rs'; echo '+++ b/f1.rs'; echo '--- a/f2.rs'; echo '+++ b/f2.rs';
  echo '--- a/f3.rs'; echo '+++ b/f3.rs'; echo '--- a/f4.rs'; echo '+++ b/f4.rs';
  echo '--- a/f5.rs'; echo '+++ b/f5.rs'; } > "$MANY.run/sandbox.diff"
echo "files_changed=0 5 insertions=1 deletions=0" > "$MANY.run/sandbox.numstat"
mk "$PL/packet-05.md" '# packet-05
test: cargo test --test ok
files_allowed: [a.rs]
acceptance: -> exit 0'
if "$HERE/accept.sh" M1 packet-05 "$MANY" >/dev/null 2>&1; then
  bad "5 files without waiver accepted - limit not checked"
else
  ok "5 files without limit_waiver rejected"
fi
mk "$PL/packet-06.md" '# packet-06
test: cargo test --test ok
files_allowed: [a.rs, b.rs, c.rs, d.rs, e.rs]
limit_waiver: include_str: migration and registration - one unit
acceptance: -> exit 0'
if "$HERE/accept.sh" M1 packet-06 "$MANY" >/dev/null 2>&1; then
  ok "5 files with limit_waiver accepted"
else
  bad "5 files with limit_waiver rejected — waiver is not considered"
fi

printf '\n────────────────────────────────────────\n'
printf 'passed: %d   failed: %d\n' "$PASS" "$FAIL"
[ "$FAIL" -gt 0 ] && exit 1
exit 0
