#!/usr/bin/env bash
# -*- mode: sh; sh-shell: bash -*-
#
# record.sh VAR TOKENS MODEL [NOTE]
#   VAR    — variant name (V0, V1, V2, ..., V6b ...), without tabs/line breaks
#   TOKENS — integer >= 0 (number from provider counter)
#   MODEL  — actual model of the active agent (required, P4)
#   NOTE   — optional note
# Appends a line to .ablation/results/ledger.tsv and rebuilds TABLE.md
# (The derived section is preserved and rewritten only by derive.sh).

set -euo pipefail
SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=./_lib.sh
source "$SCRIPT_DIR/_lib.sh"

[ $# -ge 3 ] || die "usage: record.sh VAR TOKENS MODEL [NOTE]"

VAR="$1"; TOKENS="$2"; MODEL="$3"; NOTE="${4:--}"

[ -n "$VAR" ]     || die "VAR empty"
case "$TOKENS" in
  ''|*[!0-9]*) die "TOKENS should be a non-negative integer: '$TOKENS'" ;;
esac
[ -n "$MODEL" ]   || die "MODEL required (P4): actual model of the active agent"
case "$VAR" in
  *$'\t'*|*$'\n'*) die "VAR should not contain tabs/line breaks" ;;
esac

mkdir -p -- "$RESULTS_ROOT"
ledger="$RESULTS_ROOT/ledger.tsv"
md="$RESULTS_ROOT/TABLE.md"
[ -f "$ledger" ] || printf 'VAR\tTOKENS\tMODEL\tNOTE\tTS\n' > "$ledger"

ts="$(stamp)"
printf '%s\t%s\t%s\t%s\t%s\n' "$VAR" "$TOKENS" "$MODEL" "$NOTE" "$ts" >> "$ledger"

inner="$(derived_inner_current "$md")"
render_table "$ledger" "$md" "$inner"

log "recorded: $VAR $TOKENS $MODEL ($NOTE)"
printf '%s\n' "$VAR	$TOKENS	$MODEL	$NOTE	$ts"