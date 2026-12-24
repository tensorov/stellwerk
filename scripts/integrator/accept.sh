#!/usr/bin/env bash
# accept.sh — acceptance of a packet after a run. Usage:
#   scripts/integrator/accept.sh <milestone> <packet> <sandbox>
#
# Five checks, each of which closes a real gap session #2:
#
# (a) packet test runs AUTONOMOUSLY — not by worker report, but here.
#     Session #2: milestone was attached on M1, and M2-packet "passed" by checking foreign
#     crate. Milestone is now a REQUIRED parameter, not a constant.
#
# (b) RED and GREEN have DIFFERENT criteria. Session #2: one criterion "test green"
#     for all packets, because RED packets could not be accepted, and GREEN packets
#     could pass, without any checks.
#
# (c) the number of assert! in tests did not decrease — the test is not weakened.
#
# (d) file limits are checked, taking into account limit_waiver. Session #2: limit
#     calculated but not used, and the packet with 4 files was declared successful.
#
# (e) new test file does not cause false alarm: file is not in the base → compare
#     nothing to compare, and absence is considered normal, not a weakness.
#
# Return code: 0 — accepted; 1 — rejected (each check prints the reason).
set -uo pipefail

MILESTONE="${1:?milestone is required (M1|M2|M3)}"
PACKET="${2:?packet is required (packet-NN)}"
SANDBOX="${3:?sandbox is required}"
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
BASE_REF="${STELLWERK_BASE:-main}"
PLANS_DIR="${STELLWERK_PLANS_DIR:-$ROOT/.sisyphus/plans}"
PKT_FILE="$PLANS_DIR/$MILESTONE/$PACKET.md"
MAX_FILES=3

fails=0
ok()   { printf '  \033[32mok\033[0m   %s\n' "$1"; }
bad()  { fails=$((fails+1)); printf '  \033[31mFAIL\033[0m %s\n' "$1"; }

[ -f "$PKT_FILE" ]     || { echo "accept: no packet $PKT_FILE" >&2; exit 1; }
[ -d "$SANDBOX" ]      || { echo "accept: no sandbox $SANDBOX" >&2; exit 1; }

field() { grep -m1 "^$1:" "$PKT_FILE" | sed "s/^$1: *//"; }

# Markdown section body: from `## <heading>` to next `## `. Header may
# have clarification in parentheses (`## Acceptance (owner launches itself)`).
has_section() { grep -qE "^## $1" "$PKT_FILE"; }
section_body() {
  awk -v pat="$1" '
    $0 ~ ("^## " pat) { inside = 1; next }
    inside && /^## / { exit }
    inside { print }
  ' "$PKT_FILE"
}
first_cargo_test() {
  awk '{
    line = $0
    sub(/^[[:space:]]+/, "", line)
    sub(/^\$[[:space:]]+/, "", line)
    if (line ~ /^cargo test([[:space:]]|$)/) {
      sub(/[[:space:]]*;.*$/, "", line)
      print line
      exit
    }
  }'
}
join_lines() {
  awk 'NF { out = (out == "" ? $0 : out ", " $0) } END { print out }'
}
# N2: frontmatter `allowed_changes:` — multiline `- path` or inline `[a, b]`.
files_from_frontmatter() {
  awk '
    /^---[[:space:]]*$/ { fm++; next }
    fm == 1 && /^allowed_changes:/ {
      line = $0
      sub(/^allowed_changes:[[:space:]]*/, "", line)
      if (line ~ /^\[/) {
        gsub(/[\[\]]/, "", line)
        n = split(line, a, ",")
        for (i = 1; i <= n; i++) {
          gsub(/^[[:space:]]+|[[:space:]]+$/, "", a[i])
          if (a[i] != "") print a[i]
        }
        next
      }
      inlist = 1
      next
    }
    fm == 1 && inlist && /^[[:space:]]+-[[:space:]]/ {
      line = $0
      sub(/^[[:space:]]+-[[:space:]]*/, "", line)
      print line
      next
    }
    fm == 1 && inlist && /^[^[:space:]]/ { inlist = 0 }
  ' "$PKT_FILE"
}
# N1/TUI: `## files_allowed` — bullets, path in backticks or until «—».
files_from_section() {
  section_body "files_allowed" | awk '
    /^[[:space:]]*-[[:space:]]/ {
      line = $0
      sub(/^[[:space:]]*-[[:space:]]*/, "", line)
      if (match(line, /`[^`]+`/)) {
        line = substr(line, RSTART + 1, RLENGTH - 2)
      } else {
        sub(/[[:space:]]+—.*$/, "", line)
      }
      print line
    }'
}

TEST_CMD=""
FILES_ALLOWED=""
WAIVER="$(field limit_waiver)"
GOAL="$(field goal)"
ACCEPT="$(field acceptance)"

if has_section "files_allowed"; then
  FILES_ALLOWED="$(files_from_section | join_lines)"
elif grep -q '^allowed_changes:' "$PKT_FILE"; then
  FILES_ALLOWED="$(files_from_frontmatter | join_lines)"
else
  FILES_ALLOWED="$(field files_allowed)"
fi
# N1/TUI write waiver in bold: `**limit_waiver:** ...`.
if [ -z "$WAIVER" ]; then
  WAIVER="$(grep -m1 '^\*\*limit_waiver:\*\*' "$PKT_FILE" \
            | sed 's/^\*\*limit_waiver:\*\*[[:space:]]*//')"
fi

# ── (a)+(b) criterion RED/GREEN ──────────────────────────────────────────────
# RED: there is a section `## RED` or legacy goal/acceptance starts with RED.
is_red=0
if has_section "RED"; then
  is_red=1
else
  case "$(printf '%s' "$GOAL" | tr '[:lower:]' '[:upper:]')" in
    RED*) is_red=1 ;;
  esac
  case "$(printf '%s' "$ACCEPT" | tr '[:lower:]' '[:upper:]')" in
    RED*) is_red=1 ;;
  esac
fi

# Command: RED — first `cargo test` from `## RED`; GREEN — from `## Acceptance`.
# Legacy packets without sections read the field `test:`.
if [ "$is_red" = 1 ]; then
  if has_section "RED"; then
    TEST_CMD="$(section_body "RED" | first_cargo_test)"
  else
    TEST_CMD="$(field test)"
  fi
else
  if has_section "Acceptance"; then
    TEST_CMD="$(section_body "Acceptance" | first_cargo_test)"
  else
    TEST_CMD="$(field test)"
  fi
fi

echo "=== accept: $MILESTONE/$PACKET ==="
echo "  test:        ${TEST_CMD:-NO_TEST_COMMAND}"
echo "  files:       $FILES_ALLOWED"
[ -n "$WAIVER" ] && echo "  limit_waiver: $WAIVER"

# No `cargo test` — is a separate state, not "accepted by default".
if [ -z "$TEST_CMD" ]; then
  bad "(a/b) NO_TEST_COMMAND: no cargo test in the packet — acceptance is impossible"
  printf '\naccept: REJECTED (NO_TEST_COMMAND)\n'
  exit 1
fi

RUNDIR=$(mktemp -d /tmp/accept-XXXXXX)
read -r -a TEST_ARGV <<< "$TEST_CMD"
if (cd "$SANDBOX" && "${TEST_ARGV[@]}") > "$RUNDIR/test.log" 2>&1; then
  TEST_RC=0
else
  TEST_RC=$?
fi
RESULT_LINE="$(grep -E '^test result:' "$RUNDIR/test.log" | head -1)"

if [ "$is_red" = 1 ]; then
  echo "  (a/b) RED-packet: expects FAULT"
  if [ "$TEST_RC" -eq 0 ]; then
    bad "(b) RED-packet passed — is the acceptance inverted? Check the packet."
  elif grep -qE 'error\[E[0-9]+\]|error: could not compile' "$RUNDIR/test.log"; then
    bad "(b) Compilation failure, not on a stub/assert"
    head -12 "$RUNDIR/test.log" | sed 's/^/        /'
  else
    ok "(b) Failed as intended: $(grep -oE 'not (yet )?implemented[^"]*' "$RUNDIR/test.log" | head -1)"
  fi
else
  echo "  (a/b) GREEN-packet: expects PROGRESSION"
  if [ "$TEST_RC" -ne 0 ]; then
    bad "(a) Packet test failed (rc=$TEST_RC): $RESULT_LINE"
    grep -E '^(test|error)' "$RUNDIR/test.log" | head -8 | sed 's/^/        /'
  elif ! printf '%s' "$RESULT_LINE" | grep -qE '^test result: ok\.'; then
    bad "(a) Test completed, but strings 'test result: ok.' no — output is uninformative"
  elif ! printf '%s' "$RESULT_LINE" | grep -qE '[1-9][0-9]* passed'; then
    bad "(a) Test is green, but no completed tests ($RESULT_LINE) — acceptance is empty"
  else
    ok "(a) $RESULT_LINE"
  fi
fi

# ── (c) integrity: the number of assert! did not decrease ───────────────────────────
if [ -d "$SANDBOX/crates" ]; then
  weakened=""
  while IFS= read -r f; do
    rel="${f#$SANDBOX/}"
    if git -C "$ROOT" cat-file -e "$BASE_REF:$rel" 2>/dev/null; then
      before=$(git -C "$ROOT" show "$BASE_REF:$rel" | grep -cE 'assert!|assert_eq!|panic!')
      after=$(grep -cE 'assert!|assert_eq!|panic!' "$f")
      [ "$before" != "$after" ] && weakened="$weakened $rel($before→$after)"
    fi
    # the file is not in the base → new test, nothing to compare with: this is normal (e)
  done < <(find "$SANDBOX/crates" -path '*/tests/*.rs' -type f 2>/dev/null | sort)
  if [ -n "$weakened" ]; then
    bad "(c) the number of checks has changed:$weakened"
  else
    ok "(c) tests are not weakened (new files are correctly skipped)"
  fi
fi

# ── (d) file limit is verified ────────────────────────────────────────────
# The exact list of changed files is taken from the dispatch artifacts. Fallback -
# only sources: target/ contains dozens of artifacts, and counting them
# would give a nonsensical "36 files".
if [ -f "$SANDBOX.run/sandbox.diff" ]; then
  # Path — SECOND field of the line '+++ b/<path>'; take $1 can't: this is a literal '+++',
  # and all files would collapse into one unique element.
  NF=$(grep -E '^\+\+\+ ' "$SANDBOX.run/sandbox.diff" 2>/dev/null \
        | awk '{print $2}' | sed "s|^$SANDBOX/||" | sort -u | wc -l | tr -d ' ')
elif [ -d "$SANDBOX/.git" ] || [ "$SANDBOX" = "$ROOT" ]; then
  # The packet is implemented by the integrator directly in the repository: exact measure - git.
  # File fallback here would give garbage (when 'sandbox = root repo' everything
  # created later Cargo.toml is considered a change).
  NF=$(git -C "$SANDBOX" status --porcelain 2>/dev/null | wc -l | tr -d ' ')
else
  NF=0
fi
NF="${NF:-0}"
if [ "$NF" -gt "$MAX_FILES" ] && [ -z "$WAIVER" ]; then
  bad "(d) $NF files (limit $MAX_FILES) and there is no limit_waiver field in the packet"
elif [ "$NF" -gt "$MAX_FILES" ] && [ -n "$WAIVER" ]; then
  ok "(d) $NF files > $MAX_FILES, but limit_waiver is present: $WAIVER"
else
  ok "(d) $NF files (limit $MAX_FILES)"
fi

printf '\n'
if [ "$fails" -gt 0 ]; then
  printf 'accept: REJECTED (%d checks failed)\n' "$fails"
  exit 1
fi
printf 'accept: ACCEPTED\n'
exit 0
