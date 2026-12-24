#!/usr/bin/env bash
# -*- mode: sh; sh-shell: bash -*-
#
# calibrate.sh — ONE measurement V0 (clean runtime) for metric calibration.
# Prints input / cache.read / cache.write / context_input (first step)
# and instruction: compare once context_input with UI/provider-counter
# fix ABLATION_METRIC (input or context_input; default context_input).
#
#   MODEL=provider/model ./scripts/ablation/calibrate.sh
#
# Is not a measurement for the solution: it is a check of consistency of counters.
# After the measurement, the state is restored (restore from LATEST) and
# current-run.env is reset so that run-all starts from a clean state.

set -euo pipefail
SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=./_lib.sh
source "$SCRIPT_DIR/_lib.sh"

[ -n "${MODEL:-}" ] || die "MODEL is not specified: MODEL=provider/model $(basename "$0")"

VAR=V0
REP=cal

# run-one applies V0 (if not already applied), writes raw and usage.json.
ok="$(MODEL="$MODEL" "$SCRIPT_DIR/run-one.sh" "$VAR" "$REP")"
log "$ok"
rundir="$(printf '%s\n' "$ok" | sed -n 's/.*raw=\(.*\)$/\1/p')"
[ -n "$rundir" ] && [ -f "$rundir/usage.json" ] || die "calibrate: could not find usage.json for V0"

V0_USAGE="$rundir/usage.json"

printf '\n== Calibration V0 (raw: %s) ==\n' "$rundir"
"$PYTHON3" - "$V0_USAGE" <<'PY'
import json, sys
u = json.load(open(sys.argv[1]))
f, a = u["first_step"], u["all_steps"]
print(f"valid            : {u.get('valid')}")
print(f"session_id       : {u.get('session_id') or '-'}")
print(f"steps            : {u.get('steps')}")
print(f"tokens.input     : {f['input']}")
print(f"tokens.cache.read: {f['cache_read']}")
print(f"tokens.cache.write:{f['cache_write']}")
print(f"context_input    : {f['context_input']}   (input + cache.read + cache.write)")
print(f"all_steps.context_input (diagnostics): {a['context_input']}")
print()
print("Compare ONCE context_input =", f["context_input"], " with the UI/provider counter.")
print("  if UI matches input        -> export ABLATION_METRIC=input")
print("  if UI matches context_input -> ABLATION_METRIC=context_input (default)")
print("Then run: MODEL=provider/model ./scripts/ablation/run-all.sh")
PY

# Restore state: restore from LATEST (snapshot pre-V0 created run-one during apply)
# and reset current-run.env so that run-all starts from a clean state.
"$SCRIPT_DIR/restore.sh" >/dev/null 2>&1 || die "calibrate: restore LATEST failed (no pre-V0 snapshot?)"
rm -f -- "$CURRENT_RUN_ENV"
log "calibrate: state restored, current-run.env reset"
exit 0