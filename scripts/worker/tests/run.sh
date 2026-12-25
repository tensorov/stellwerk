#!/usr/bin/env bash
# run.sh — regression launcher. One command: scripts/worker/tests/run.sh
#
# Each test must PASS on the ACCEPTED launcher and FAIL on the ACCEPTED sandbox.
# There is no contract (T1 export, T2 export empty, T3/T4 budget, T5 norm).
# Cycle detector, T6 fmt post-flight, T7 clippy post-flight) recorded
# Acceptance testing of ADR docs/adr/0001-manual-async-fn.md based on session #3 review in .night/STATE.md.
#
# Only stdlib: bash + python3. No external dependencies, no network.
set -uo pipefail

WORKER="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
ROOT="$(cd "$WORKER/../.." && pwd)"
TMP="$(mktemp -d /tmp/worker-tests-XXXXXX)"
trap 'rm -rf "$TMP"' EXIT
export SANDBOX_ROOT="$TMP/sandboxes"

PASS=0; FAIL=0; FAILED_NAMES=""

ok()   { PASS=$((PASS+1)); printf '  \033[32mok\033[0m   %s\n' "$1"; }
bad()  { FAIL=$((FAIL+1)); FAILED_NAMES="$FAILED_NAMES $1"; printf '  \033[31mFAIL\033[0m %s\n' "$1"; shift; [ $# -gt 0 ] && printf '        %s\n' "$@"; }
head2(){ printf '\n\033[1m%s\033[0m\n' "$1"; }

# Acceptance tests ────────────────────────────────────────────────────────────────
# mk_jsonl <file> <tool_steps> <input_cum> <turns> [mode] [stop] [last_role]
#         [last_usage] [marker] [broken_tail]
# Deterministic synthesis of a stream that loop_guard and validity_gate read.
# The optional tail assigns SEPARATE defects in the final form (F-20), each
# One at a time, to ensure the reason for rejection does not obscure another:
# stop=none — provider did not report the reason for stopping (unreported)
# stop = error | aborted | toolUse — declared unsuccessful
# last_role = toolResult, last_usage = 0 — no final message_end from the assistant
# marker=none|end|settled — only agent_end
# broken_tail = 1 — last line is not JSON (broken record)
mk_jsonl() {
  python3 - "$@" <<'PY'
import json, sys
path, steps, input_cum, turns = sys.argv[1], int(sys.argv[2]), int(sys.argv[3]), int(sys.argv[4])
# 5th positional argument — MODE ('ident' | 'varied'), not an instrument name.
mode = sys.argv[5] if len(sys.argv) > 5 else 'ident'
stop = sys.argv[6] if len(sys.argv) > 6 else 'stop'
last_role = sys.argv[7] if len(sys.argv) > 7 else 'assistant'
last_usage = (sys.argv[8] if len(sys.argv) > 8 else '1') == '1'
marker = sys.argv[9] if len(sys.argv) > 9 else 'settled'
broken = (sys.argv[10] if len(sys.argv) > 10 else '0') == '1'
name = 'read'
varied = (mode == 'varied')
# input_cum is a TARGET value: split so that the sum over turn_end is
# at least the target (rounding down otherwise gives exactly the threshold, but we need "strictly above").
per = -(-input_cum // max(1, turns))
with open(path, 'w') as fh:
    def ev(o):
        fh.write(json.dumps(o) + '\n')
    ev({'type': 'session', 'version': 3, 'id': 'fix', 'timestamp': '2026-09-27T00:00:00Z'})
    g = 0
    for t in range(turns):
        for s in range(steps // turns + (1 if t < steps % turns else 0)):
            # Named tool is the same at each step: that is, the "cycle".
            if varied:
                # Arguments are unique globally: otherwise, they will repeat within the loop.
                # The identical calls and consec-guard will fail to work as intended.
                ev({'type': 'tool_execution_start', 'toolName': name,
                    'args': {'path': 'src/f%d.rs' % g, 'pattern': 'SYM%d' % g}})
            else:
                ev({'type': 'tool_execution_start', 'toolName': name,
                    'args': {'path': 'crates/stellwerk-core/src/contract.rs', 'pattern': 'TODO'}})
            g += 1
            ev({'type': 'message_update', 'usage': {'input': per, 'output': 20,
                                                    'cacheRead': 0, 'cacheWrite': 0}})
        m = {'usage': {'input': per, 'output': 20, 'cacheRead': 0, 'cacheWrite': 0}}
        if stop != 'none':
            m['stopReason'] = stop
        ev({'type': 'turn_end', 'toolResults': [], 'message': m})
    ev({'type': 'message_end', 'message': {'role': 'system', 'content': ''}})
    # Final message_end in the form of real traces: response from assistant S usage —
    # Without the usage tail, the gate should not count the run as completed.
    for i in range(turns):
        last = (i == turns - 1)
        msg = {'role': last_role if last else 'assistant', 'content': 'STATUS: DONE'}
        if not last or last_usage:
            msg['usage'] = {'input': per, 'output': 20, 'cacheRead': 0, 'cacheWrite': 0}
        ev({'type': 'message_end', 'message': msg})
    if marker in ('end', 'settled'):
        ev({'type': 'agent_end' if marker == 'end' else 'agent_settled'})
    if broken:
        fh.write('{"type": "agent_settled", "trunca')   # Rejected record
PY
}

# T1: export with real changes
head2 "T1 export: sandbox with changes → branch receives commit"
T1REPO="$TMP/repo1"; mkdir -p "$T1REPO"
git -C "$T1REPO" init -q
printf 'fn main() {}\n' > "$T1REPO/main.rs"
git -C "$T1REPO" add -A && git -C "$T1REPO" -c user.email=t@t -c user.name=t commit -qm init
# shellcheck disable=SC1091
source "$WORKER/sandbox.sh"
SB1="$(sandbox_create "$T1REPO" HEAD t1 2>/dev/null)"
printf 'fn main() { println!("hi"); }\n' > "$SB1/main.rs"
# Run step: Patch is built, until .base is alive (that's the fix).
sandbox_build_patch "$SB1" "$SB1.run/sandbox.patch" >/dev/null 2>&1
# End of run simulation: .base is removed, as it does in dispatch.
mv "$SB1.base" "$TMP/base1-gone"
( sandbox_export "$SB1" t1-branch "$T1REPO" ) > "$TMP/t1.log" 2>&1
T1RC=$?
# The export contract: branch created, change made, working tree not patched.
T1BR=$(git -C "$T1REPO" rev-parse --verify --quiet t1-branch >/dev/null && echo yes || echo no)
T1IN=$(git -C "$T1REPO" show t1-branch:main.rs 2>/dev/null | grep -c println || echo 0)
T1CLEAN=$(git -C "$T1REPO" status --porcelain | wc -l | tr -d ' ')
if [ "$T1RC" -eq 0 ] && [ "$T1BR" = yes ] && [ "$T1IN" -gt 0 ] && [ "$T1CLEAN" -eq 0 ]; then
  ok "T1 branch created with changes, working tree remains clean."
else
  bad "T1 export did not fulfill the contract" "rc=$T1RC branch=$T1BR change_in_branch=$T1IN tree_dirty=$T1CLEAN" "log: $(tail -2 "$TMP/t1.log" | tr '\n' ' ')"
fi

head2 "T1b export: no git identity → fallback commit identity"
T1BREPO="$TMP/repo1b"; mkdir -p "$T1BREPO"
git -C "$T1BREPO" init -q
printf 'fn main() {}\n' > "$T1BREPO/main.rs"
git -C "$T1BREPO" add -A && git -C "$T1BREPO" -c user.email=t@t -c user.name=t commit -qm init
SB1B="$(sandbox_create "$T1BREPO" HEAD t1b 2>/dev/null)"
printf 'fn main() { println!("identity fallback"); }\n' > "$SB1B/main.rs"
sandbox_build_patch "$SB1B" "$SB1B.run/sandbox.patch" >/dev/null 2>&1
mv "$SB1B.base" "$TMP/base1b-gone"
( unset GIT_AUTHOR_NAME GIT_AUTHOR_EMAIL GIT_COMMITTER_NAME GIT_COMMITTER_EMAIL EMAIL; \
  GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_SYSTEM=/dev/null HOME="$TMP/home1b-empty" \
  XDG_CONFIG_HOME="$TMP/xdg1b-empty" \
  sandbox_export "$SB1B" t1b-branch "$T1BREPO" ) > "$TMP/t1b.log" 2>&1
T1BRC=$?
T1BBR=$(git -C "$T1BREPO" rev-parse --verify --quiet t1b-branch >/dev/null && echo yes || echo no)
T1BIN=$(git -C "$T1BREPO" show t1b-branch:main.rs 2>/dev/null | grep -c 'identity fallback' || echo 0)
T1BCLEAN=$(git -C "$T1BREPO" status --porcelain | wc -l | tr -d ' ')
if [ "$T1BRC" -eq 0 ] && [ "$T1BBR" = yes ] && [ "$T1BIN" -gt 0 ] && [ "$T1BCLEAN" -eq 0 ]; then
  ok "T1b export commits with fallback identity and leaves the tree clean."
else
  bad "T1b export without Git identity did not fulfill the contract" "rc=$T1BRC branch=$T1BBR change_in_branch=$T1BIN tree_dirty=$T1BCLEAN" "log: $(tail -2 "$TMP/t1b.log" | tr '\n' ' ')"
fi

# T2: export unchanged
head2 "T2 export is empty: accepted, branch does not create"
T2REPO="$TMP/repo2"; mkdir -p "$T2REPO"
git -C "$T2REPO" init -q
printf 'fn main() {}\n' > "$T2REPO/main.rs"
git -C "$T2REPO" add -A && git -C "$T2REPO" -c user.email=t@t -c user.name=t commit -qm init
SB2="$(sandbox_create "$T2REPO" HEAD t2 2>/dev/null)"
( sandbox_export "$SB2" t2-branch "$T2REPO" ) > "$TMP/t2.log" 2>&1
T2RC=$?
if [ "$T2RC" -ne 0 ] && grep -qi 'export: no changes' "$TMP/t2.log"; then
  ok "T2 export unchanged rejected (rc=$T2RC) and did not create a branch."
else
  bad "T2 export with no changes behaved incorrectly" "rc=$T2RC (expected != 0)" "log: $(tail -2 "$TMP/t2.log" | tr '\n' ' ')"
fi

# T3: budget for tool_steps
head2 "T3 budget: tool_steps=31 → FAILED(budget)"
mk_jsonl "$TMP/budget-steps.jsonl" 31 20000 8
python3 "$WORKER/validity_gate.py" --jsonl "$TMP/budget-steps.jsonl" \
  --out "$TMP/t3.json" --max-tool-steps 30 > "$TMP/t3.log" 2>&1
T3RC=$?
T3VALID=$(python3 -c "import json;print(json.load(open('$TMP/t3.json'))['valid'])" 2>/dev/null || echo missing)
if [ "$T3RC" -ne 0 ] && [ "$T3VALID" = "False" ]; then
  ok "T3 exceeds steps rejected (rc=$T3RC, valid=False)"
else
  bad "T3 exceeds steps - NOT rejected" "rc=$T3RC valid=$T3VALID (expected rc!=0, False)"
fi

# T4: budget for input_cum
head2 "T4 budget: input_cum=300001 → FAILED(budget)"
mk_jsonl "$TMP/budget-input.jsonl" 5 300001 8
python3 "$WORKER/validity_gate.py" --jsonl "$TMP/budget-input.jsonl" \
  --out "$TMP/t4.json" --max-input-cum 300000 > "$TMP/t4.log" 2>&1
T4RC=$?
T4VALID=$(python3 -c "import json;print(json.load(open('$TMP/t4.json'))['valid'])" 2>/dev/null || echo missing)
if [ "$T4RC" -ne 0 ] && [ "$T4VALID" = "False" ]; then
  ok "T4 context overflow rejected (rc=$T4RC, valid=False)"
else
  bad "T4 context overflow NOT rejected" "rc=$T4RC valid=$T4VALID (expected rc!=0, False)"
fi

# Normal passes, zipped runs caught.
head2 "T5 norm → VALID; cyclic M1 (38–43 steps) → caught"
mk_jsonl "$TMP/norm.jsonl" 9 40000 5
python3 "$WORKER/validity_gate.py" --jsonl "$TMP/norm.jsonl" \
  --out "$TMP/t5n.json" --max-tool-steps 30 --max-input-cum 300000 > "$TMP/t5n.log" 2>&1
T5RC=$?
if [ "$T5RC" -eq 0 ]; then
  ok "T5 norm (9 steps, 40k input) passed validation."
else
  bad "T5 is rejected." "$(tail -2 "$TMP/t5n.log" | tr '\n' ' ')"
fi
# Metrics are taken from the validity.json run sessions #2 (real run.jsonl from /tmp)
# The files did not persist — only the validity.json file was committed to the repository, so the fixtures
# Rebuilt with the fixed numbers: steps and input_cum).
# Real runs M1: 38-43 steps, input_cum 480-790k, calls DIFFERENT.
# Consec-guard did not catch (validity.json: valid=true) — it is the budget's responsibility.
T5LOOP=0; T5LOOPD=0
for spec in "38 650318" "43 787190" "31 481021"; do
  set -- $spec
  mk_jsonl "$TMP/loop-$1.jsonl" "$1" "$2" 40 varied
  python3 "$WORKER/validity_gate.py" --jsonl "$TMP/loop-$1.jsonl" \
    --out "$TMP/t5l-$1.json" --max-tool-steps 30 --max-input-cum 300000 >/dev/null 2>&1
  V=$(python3 -c "import json;print(json.load(open('$TMP/t5l-$1.json'))['valid'])" 2>/dev/null || echo err)
  if [ "$V" = "False" ]; then T5LOOP=$((T5LOOP+1)); else T5LOOPD=$((T5LOOPD+1)); fi
done
if [ "$T5LOOP" = "3" ]; then
  ok "T5 has accepted all 3 two-step runs M1 (38/43/31 steps)."
else
  bad "T5 zoned runs NOT caught by budget-guard" "Accepted $T5LOOP from 3, skipped $T5LOOPD"
fi
# The multi-step run should not be caught by consec-guard — this confirms that
# Budget thresholds close the real failure mode, not just the obvious cycle.
mk_jsonl "$TMP/varied-25.jsonl" 25 200000 10 varied
if python3 "$WORKER/loop_guard.py" --jsonl "$TMP/varied-25.jsonl" --trigger "$TMP/lg2.json" \
     --consec-limit 20 --total-limit 0 --dry-run >/dev/null 2>&1; then
  bad "T5 consec-guard catches multi-step run" "This is a false trigger, debugging fixture."
else
  ok "T5 consec-guard is silent on the multi-step run (catcher - budget)"
fi

# Test accepts budget calibration.
# The threshold steps must be higher than legitimate work (31 steps for M2 packet-03).
# Threshold context — below all observed runaway (480k). If these numbers
# Changes silently, test fails.
head2 "T5d calibration: steps above legitimate work, context below all runs"
# Numbers are taken from the assignment string, not any occurrence of the name: in dispatch.conf
# There is a comment using these names, and grep on it returned an empty result.
MAXS=$(grep -E '^MAX_TOOL_STEPS=\$\{MAX_TOOL_STEPS:-[0-9]+\}' "$WORKER/dispatch.conf" | grep -oE '[0-9]+' | tail -1)
MAXI=$(grep -E '^MAX_INPUT_CUM=\$\{MAX_INPUT_CUM:-[0-9]+\}'  "$WORKER/dispatch.conf" | grep -oE '[0-9]+' | tail -1)
if [ -n "$MAXS" ] && [ -n "$MAXI" ] && [ "$MAXS" -ge 40 ] && [ "$MAXI" -le 400000 ]; then
  ok "Calibration: MAX_TOOL_STEPS=$MAXS (>=40), MAX_INPUT_CUM=$MAXI (<=400k)"
else
  bad "The calibration is incorrect." "MAX_TOOL_STEPS (≥40) ${MAXS:-empty}, MAX_INPUT_CUM (≤400000) ${MAXI:-empty}"
fi

# T6: post-flight formatting (read-only)
# The contract has intentionally been modified. Previously, postflight executed `cargo fmt --all`.
# i.e. rewrote code and reported "clean". But the patch at this point had already
# been built from the working agent's output, so a reformatted copy was checked,
# while the unformatted patch went into the branch (90 review comments in
# canary/m2-packet-03 with the verdict "fmt clean"). Now only --check.
head2 "T6 fmt: unformatted code REJECTS and is NOT REWRITTEN"
if declare -f sandbox_postflight >/dev/null 2>&1; then
  T6REPO="$TMP/repo6"; mkdir -p "$T6REPO/src"
  git -C "$T6REPO" init -q
  printf '[package]\nname = "x"\nversion = "0.0.1"\nedition = "2021"\n' > "$T6REPO/Cargo.toml"
  # The unformatted src/main.rs: fmt should be rejected.
  printf 'fn  main( ) {let x=1;   println!("{}",x);}\n' > "$T6REPO/src/main.rs"
  git -C "$T6REPO" add -A && git -C "$T6REPO" -c user.email=t@t -c user.name=t commit -qm init
  SB6="$(sandbox_create "$T6REPO" HEAD t6 2>/dev/null)"
  T6BEFORE="$(md5sum "$SB6/src/main.rs" | cut -d' ' -f1)"
  ( sandbox_postflight "$SB6" ) > "$TMP/t6.log" 2>&1
  T6RC=$?
  T6AFTER="$(md5sum "$SB6/src/main.rs" | cut -d' ' -f1)"
  if [ "$T6RC" -ne 0 ] && grep -qi 'fmt' "$TMP/t6.log"; then
    ok "T6a unformatted code rejected (rc=$T6RC)"
  else
    bad "T6a unformatted code REJECTED" "rc=$T6RC log: $(tail -2 "$TMP/t6.log" | tr '\n' ' ')"
  fi
  if [ "$T6BEFORE" = "$T6AFTER" ]; then
    ok "The T6b bytes in the sandbox remain unchanged (–check, not –all: the gate checks, not fixes)."
  else
    bad "T6b postflight REGENERATED code" "The gate rejected the artifact that was supposed to go into the branch."
  fi
else
  bad "The T6 sandbox_postflight is not declared." "The patch to sandbox.sh did not add the post-flight function."
fi

# ── T7: post-flight clippy ─────────────────────────────────────────────────
head2 "T7 clippy: clippy-warning → validation FAILED(clippy), export is forbidden"
if declare -f sandbox_postflight >/dev/null 2>&1; then
  T7REPO="$TMP/repo7"; mkdir -p "$T7REPO"
  git -C "$T7REPO" init -q
  printf '[package]\nname = "y"\nversion = "0.0.1"\nedition = "2021"\n' > "$T7REPO/Cargo.toml"
  mkdir -p "$T7REPO/src"
  # Exactly what Clippy::all complains about: manual split_once followed by character comparison.
  cat > "$T7REPO/src/main.rs" <<'RS'
fn split(s: &str) -> bool {
    let p = s.splitn(2, "://").nth(1);
    p.map(|r| r.find(|c| c == '/' || c == '?' || c == '#').is_none()).unwrap_or(false)
}
fn main() { let _ = split("a://b"); }
RS
  # Formatting the fixture EARLY. Otherwise, a new read-only fmt gate rejects it.
  # On fmt-stage, not reaching clippy, and tests check what it does not assert.
  # The test isolates the clippy stage precisely.
  ( cd "$T7REPO" && cargo fmt --all >/dev/null 2>&1 )
  git -C "$T7REPO" add -A && git -C "$T7REPO" -c user.email=t@t -c user.name=t commit -qm init
  SB7="$(sandbox_create "$T7REPO" HEAD t7 2>/dev/null)"
  ( sandbox_postflight "$SB7" ) > "$TMP/t7.log" 2>&1
  T7RC=$?
  if [ "$T7RC" -ne 0 ] && grep -qi 'clippy' "$TMP/t7.log"; then
    ok "T7 clippy-warning rejected by post-flight (rc=$T7RC)"
  else
    bad "T7 clippy-warning NOT rejected" "rc=$T7RC (expected != 0) log: $(tail -3 "$TMP/t7.log" | tr '\n' ' ')"
  fi
else
  bad "The T7 sandbox_postflight is not defined." "The patch to sandbox.sh did not add the post-flight function."
fi

# T8: replay calibration token profiles (deterministic and test-local).
# No runtime traces ship in the public tree; these profiles reproduce the observed
# token totals and stop reasons with synthetic JSONL.
head2 "T8 replay: Calibration profiles yield expected verdicts."
TR="$TMP/traces"
mkdir -p "$TR"
python3 - "$TR" <<'PYEOF'
import json, os, sys
tr = sys.argv[1]
profiles = {
    'normal': (4, 5, 13403, 23056, 'stop'),
    'cli-red': (24, 31, 49300, 278768, 'toolUse'),
    'taskfile-early': (24, 31, 75292, 454832, 'toolUse'),
    'taskfile-late': (26, 31, 69665, 521904, 'toolUse'),
    'canary': (35, 40, 135814, 519808, 'stop'),
}
for name, (turns, steps, input_total, cache_total, stop) in profiles.items():
    events = [
        {'type': 'session', 'version': 3, 'id': name},
        {'type': 'agent_start'},
    ]
    for step in range(steps):
        events.append({'type': 'tool_execution_start', 'toolCallId': 'call-%d' % step,
                       'toolName': 'bash'})
    for turn in range(turns):
        input_part = input_total // (turns - turn)
        cache_part = cache_total // (turns - turn)
        input_total -= input_part
        cache_total -= cache_part
        message = {'usage': {'input': input_part, 'cacheRead': cache_part, 'cacheWrite': 0}}
        if turn == turns - 1:
            message['stopReason'] = stop
        events.append({'type': 'turn_end', 'message': message})
    events.append({'type': 'message_end', 'message': {'role': 'system'}})
    events.append({'type': 'message_end', 'message': {
        'role': 'assistant', 'usage': {'input': 1, 'cacheRead': 0, 'cacheWrite': 0}}})
    events.append({'type': 'agent_settled' if stop == 'stop' else 'agent_end'})
    with open(os.path.join(tr, name + '.jsonl'), 'w', encoding='utf-8') as fh:
        for event in events:
            fh.write(json.dumps(event) + '\n')
PYEOF
T8OK=0; T8BAD=0
replay() { # <file> <expected valid: true|false> <description>
  local f="$TR/$1.jsonl" want="$2" desc="$3"
  python3 "$WORKER/validity_gate.py" --jsonl "$f" --out "$TMP/replay-$1.json" \
    --max-tool-steps 60 --max-input-cum 0 >/dev/null 2>&1
  local got
  got=$(python3 -c "import json;print(str(json.load(open('$TMP/replay-$1.json'))['valid']).lower())" 2>/dev/null || echo err)
  if [ "$got" = "$want" ]; then
    T8OK=$((T8OK+1)); ok "T8 $desc → valid=$got (expected $want)"
  else
    T8BAD=$((T8BAD+1)); bad "T8 $desc → valid=$got, expected $want"
  fi
}
replay normal         true  "M2-01 36k norm"
replay cli-red        false "M2-03 328k incomplete (stop=toolUse) — F-20"
replay taskfile-early false "M2-02 530k incomplete (stop=toolUse) — F-20"
replay taskfile-late  false "M2-02 591k incomplete (stop=toolUse) — F-20"
replay canary         true  "M2-03 656k legitimate — budget disabled"
# T8c: the budget option still activates when explicitly requested.
# The legitimate canary must then be rejected with invalid_reason=budget.
python3 "$WORKER/validity_gate.py" --jsonl "$TR/canary.jsonl" --out "$TMP/old.json" \
  --max-tool-steps 60 --max-input-cum 300000 >/dev/null 2>&1
OLD=$(python3 -c "import json;print(str(json.load(open('$TMP/old.json'))['valid']).lower())" 2>/dev/null || echo err)
if [ "$OLD" = "false" ]; then
  ok "T8c option is rejected: --max-input-cum 300000 rejects the canary (counter is not dead)."
else
  bad "T8c option is not working." "The trace passed the 300,000 threshold, so the counter branch is dead."
fi
OLDR=$(python3 -c "import json;print(json.load(open('$TMP/old.json')).get('invalid_reason','NO_FIELD'))" 2>/dev/null || echo missing)
if [ "$OLDR" = "budget" ]; then
  ok "T8c2 canary rejection is attributed to budget (not a new F-20 condition)"
else
  bad "T8c2 rejection not attributed to the counter" "invalid_reason=$OLDR (expected budget)"
fi
# T8d: the counter remains a metric in the report even when it does not reject.
MCUM=$(python3 -c "import json;print(json.load(open('$TMP/old.json'))['total_input_cum'])" 2>/dev/null || echo 0)
if [ "${MCUM:-0}" -gt 600000 ] 2>/dev/null; then
  ok "The counter remains a metric in the report (total_input_cum=$MCUM)."
else
  bad "T8d metric lost" "total_input_cum=$MCUM (expected >600000)"
fi

# T9: Creates a branch, not a simple patch.
# Canary sessions #3 caught: export printed 'export: OK', did not create branch.
# Applied the patch directly to the working tree. Argument <branch> was used only.
# We verify all three consequences explicitly.
head2 "T9 export: branch is created, working tree remains clean."
T9REPO="$TMP/repo9"; mkdir -p "$T9REPO"
git -C "$T9REPO" init -q
printf 'fn main() {}\n' > "$T9REPO/main.rs"
git -C "$T9REPO" add -A && git -C "$T9REPO" -c user.email=t@t -c user.name=t commit -qm init
SB9="$(sandbox_create "$T9REPO" HEAD t9 2>/dev/null)"
printf 'fn main() { println!("canary"); }\n' > "$SB9/main.rs"
printf 'fn extra() {}\n' > "$SB9/extra.rs"          # A new file should also go.
sandbox_build_patch "$SB9" "$SB9.run/sandbox.patch" >/dev/null 2>&1
mv "$SB9.base" "$TMP/base9-gone"
( sandbox_export "$SB9" t9-branch "$T9REPO" ) > "$TMP/t9.log" 2>&1
T9RC=$?
# a) The branch exists.
if git -C "$T9REPO" rev-parse --verify --quiet t9-branch >/dev/null; then T9A=ok; else T9A=bad; fi
# In the branch, there is exactly one commit above the base, and exactly two files.
T9N=$(git -C "$T9REPO" rev-list --count main2..t9-branch 2>/dev/null || git -C "$T9REPO" rev-list --count HEAD..t9-branch 2>/dev/null || echo err)
T9F=$(git -C "$T9REPO" show --name-only --format="" t9-branch 2>/dev/null | grep -c . || echo 0)
# c) The working tree remains on the initial branch and clean.
T9CLEAN=$(git -C "$T9REPO" status --porcelain | wc -l | tr -d ' ')
T9CUR=$(git -C "$T9REPO" rev-parse --abbrev-ref HEAD)
[ "$T9A" = ok ] && ok "T9a branch t9-branch created" || { bad "T9a branch NOT created (rc=$T9RC)"; sed 's/^/        /' "$TMP/t9.log"; }
if [ "$T9N" = "1" ] && [ "$T9F" = "2" ]; then
  ok "T9b in branch 1, 1 commit and 2 files (main.rs + new extra.rs)"
else
  bad "T9b is incorrect." "Commits=$T9N Files=$T9F (Expected 1 and 2)"
fi
if [ "$T9CLEAN" = "0" ] && [ "$T9CUR" != "t9-branch" ]; then
  ok "The working tree T9c is clean and returned to $T9CUR (the patch was not left there)."
else
  bad "The working tree of T9c is dirty." "Uncommitted=$T9CLEAN current branch=$T9CUR"
fi
# The second export is rejected from the existing branch.
( sandbox_export "$SB9" t9-branch "$T9REPO" ) > "$TMP/t9d.log" 2>&1
if [ $? -ne 0 ] && grep -qi 'already exists' "$TMP/t9d.log"; then
  ok "The second export to the existing branch was rejected (without silent overwrite)."
else
  bad "The second export is not rejected." "$(tail -2 "$TMP/t9d.log" | tr '\n' ' ')"
fi
# The dirty working tree is rejected (otherwise, the commit would mix up the changes).
printf '// stray\n' >> "$T9REPO/main.rs"
( sandbox_export "$SB9" t9-dirty "$T9REPO" ) > "$TMP/t9e.log" 2>&1
T9ERC=$?
git -C "$T9REPO" restore main.rs 2>/dev/null || git -C "$T9REPO" checkout -q -- main.rs
if [ "$T9ERC" -ne 0 ] && grep -qi 'not clean' "$TMP/t9e.log"; then
  ok "The export is rejected from the dirty working tree."
else
  bad "The export ran on a dirty working tree." "rc=$T9ERC"
fi

# T10: fmt-gate not converted to "always reject
head2 "T10 fmt: Correct code passes (test not broken)"
if declare -f sandbox_postflight >/dev/null 2>&1; then
  T10REPO="$TMP/repo10"; mkdir -p "$T10REPO/src"
  git -C "$T10REPO" init -q
  printf '[package]\nname = "z"\nversion = "0.0.1"\nedition = "2021"\n' > "$T10REPO/Cargo.toml"
  printf 'fn main() {\n    let x = 1;\n    println!("{}", x);\n}\n' > "$T10REPO/src/main.rs"
  git -C "$T10REPO" add -A && git -C "$T10REPO" -c user.email=t@t -c user.name=t commit -qm init
  SB10="$(sandbox_create "$T10REPO" HEAD t10 2>/dev/null)"
  ( sandbox_postflight "$SB10" ) > "$TMP/t10.log" 2>&1
  T10RC=$?
  if [ "$T10RC" -eq 0 ]; then
    ok "The T10a code is accepted postflight (rc=0)."
  else
    bad "The code for T10a is rejected." "rc=$T10RC log: $(tail -2 "$TMP/t10.log" | tr '\n' ' ')"
  fi
  # Control against "sticky" rejection: after acceptance, fmt gate is required to reject.
  # Reach Clippy, otherwise the check is incomplete.
  if [ "$T10RC" -eq 0 ] && [ -f "$SB10.postflight-clippy.log" ]; then
    ok "T10b stage passed, postflight reached clippy (full check)"
  else
    bad "T10b postflight stopped at fmt" "The clippy stage was not reached — the test is incomplete."
  fi
else
  bad "The sandbox_postflight is not defined." "The patch to sandbox.sh did not add the post-flight function."
fi

# The outdated patch should not be accepted into the branch.
# Canary #3: The patch was scheduled before postflight, but postflight re-formatted it.
# Sandbox. Gate reported "clean" state, which was not present in the branch.
# We verify the invariant "exports exactly the accepted state.
head2 "T11 exports the accepted state, not an outdated patch."
T11REPO="$TMP/repo11"; mkdir -p "$T11REPO"
git -C "$T11REPO" init -q
printf 'fn main() {}\n' > "$T11REPO/main.rs"
git -C "$T11REPO" add -A && git -C "$T11REPO" -c user.email=t@t -c user.name=t commit -qm init
SB11="$(sandbox_create "$T11REPO" HEAD t11 2>/dev/null)"
# State A: The patch is being built HERE.
printf 'fn main() { println!("STATE_A_stale"); }\n' > "$SB11/main.rs"
sandbox_build_patch "$SB11" "$SB11.run/sandbox.patch" >/dev/null 2>&1
# State B: The agent re-wrote the file after the patch was built.
printf 'fn main() { println!("STATE_B_checked"); }\n' > "$SB11/main.rs"
( sandbox_export "$SB11" t11-branch "$T11REPO" ) > "$TMP/t11.log" 2>&1
T11RC=$?
T11GOT=$(git -C "$T11REPO" show t11-branch:main.rs 2>/dev/null | grep -oE "STATE_[AB]_[a-z]+" || echo none)
if [ "$T11RC" -eq 0 ] && [ "$T11GOT" = "STATE_B_checked" ]; then
  ok "T11 went to the accepted state B, not the outdated patch A."
else
  bad "T11 rolled back an outdated patch." "In branch=$T11GOT, rc=$T11RC (expected STATE_B_checked)"
fi

# T12: Export fails if the sandbox was tampered with after the patch build.
# After T11: The .base file has already been removed by the time of export. Patch
# Rebuild is not allowed, and the only way to prove that the accepted is leaving.
# Verify manifest (SHA-256 of each file at the patch build time).
head2 "T12 export rejects on sandbox after patch build"
T12REPO="$TMP/repo12"; mkdir -p "$T12REPO"
git -C "$T12REPO" init -q
printf 'fn main() {}\n' > "$T12REPO/main.rs"
git -C "$T12REPO" add -A && git -C "$T12REPO" -c user.email=t@t -c user.name=t commit -qm init
SB12="$(sandbox_create "$T12REPO" HEAD t12 2>/dev/null)"
printf 'fn main() { println!("checked"); }\n' > "$SB12/main.rs"
sandbox_build_patch "$SB12" "$SB12.run/sandbox.patch" >/dev/null 2>&1
# Imitate the end of the run: .base is deleted, the patch is retained.
mv "$SB12.base" "$TMP/base12-gone"
# After the patch was built, someone tampered with the sandbox — there's nothing to test.
printf 'fn main() { println!("tampered"); }\n' > "$SB12/main.rs"
( sandbox_export "$SB12" t12-branch "$T12REPO" ) > "$TMP/t12.log" 2>&1
T12RC=$?
if [ "$T12RC" -ne 0 ] && grep -qi 'SANDBOX CHANGED' "$TMP/t12.log"; then
  ok "T12a sandbox replacement after patch rejected (rc=$T12RC)"
else
  bad "T12a is not rejected." "rc=$T12RC log: $(tail -2 "$TMP/t12.log" | tr '\n' ' ')"
fi
if git -C "$T12REPO" rev-parse --verify --quiet t12-branch >/dev/null; then
  bad "The T12b branch was created despite the replacement." "The branch should not have appeared."
else
  ok "T12b branch not created (no data leaked)"
fi
# Control: The same path is traversed without modification (no "always reject").
SB12B="$(sandbox_create "$T12REPO" HEAD t12b 2>/dev/null)"
printf 'fn main() { println!("fine"); }\n' > "$SB12B/main.rs"
sandbox_build_patch "$SB12B" "$SB12B.run/sandbox.patch" >/dev/null 2>&1
mv "$SB12B.base" "$TMP/base12b-gone"
( sandbox_export "$SB12B" t12b-branch "$T12REPO" ) > "$TMP/t12b.log" 2>&1
if [ $? -eq 0 ] && git -C "$T12REPO" rev-parse --verify --quiet t12b-branch >/dev/null; then
  ok "T12c pristine sandbox exports (test not converted to "always fail")."
else
  bad "The pristine sandbox was rejected." "log: $(tail -2 "$TMP/t12b.log" | tr '\n' ' ')"
fi

# T8b: validity_gate reports the expected sum of input, cacheRead, and cacheWrite.
head2 "T8b metrics: calibration profiles report their expected token totals."
T8B=$(python3 - "$TMP" <<'PYEOF'
import json,os,sys
tmp=sys.argv[1]
expected={'normal':36459,
          'cli-red':328068,
          'taskfile-early':530124,
          'taskfile-late':591569,
          'canary':655622}
bad=[]
for name,want in sorted(expected.items()):
    p=os.path.join(tmp,'replay-'+name+'.json')
    if not os.path.exists(p): bad.append(name+': MISSING REPORT'); continue
    got=json.load(open(p)).get('total_input_cum')
    if got!=want: bad.append('%s: %r != %d' % (name,got,want))
print('MISMATCHES: '+'; '.join(bad) if bad else 'ALL MATCH')
PYEOF
)
case "$T8B" in
  "ALL MATCH") ok "All 5 calibration totals are reproduced by validity_gate.";;
  *) bad "T8b metrics diverged from the calibration profiles." "$T8B";;
esac

# Build artifacts do not enter the patch.
# Regression from postflight → build_patch: postflight runs
# In the sandbox, the target/ is populated, and find . -type f is used.
# target/.rustc_info.json into the patch. Export failed, and on success the branch would have received
# artifacts of the build.
head2 "The T13 target and its corresponding .git directory do not enter the patch."
T13REPO="$TMP/repo13"; mkdir -p "$T13REPO"
git -C "$T13REPO" init -q
printf 'fn main() {}\n' > "$T13REPO/main.rs"
mkdir -p "$T13REPO/target/debug"
printf 'binary-blob\n' > "$T13REPO/target/debug/.rustc_info.json"
printf 'artifact\n' > "$T13REPO/target/debug/app.o"
git -C "$T13REPO" add -A && git -C "$T13REPO" -c user.email=t@t -c user.name=t commit -qm init
SB13="$(sandbox_create "$T13REPO" HEAD t13 2>/dev/null)"
printf 'fn main() { println!("real change"); }\n' > "$SB13/main.rs"
# Artifacts change after the sandbox is created — just like cargo does in postflight.
printf 'CHANGED-ARTIFACT\n' > "$SB13/target/debug/.rustc_info.json"
printf 'CHANGED-OBJ\n' > "$SB13/target/debug/app.o"
sandbox_build_patch "$SB13" "$SB13.run/sandbox.patch" >/dev/null 2>&1
if grep -qE 'target/|\.rustc_info|app\.o' "$SB13.run/sandbox.patch" 2>/dev/null; then
  bad "Build artifacts have been included in the patch." "$(grep -oE 'b/[^ ]*' "$SB13.run/sandbox.patch" | head -4 | tr '\n' ' ')"
else
  ok "T13a artifacts are excluded from the patch."
fi
if grep -q 'main.rs' "$SB13.run/sandbox.patch" 2>/dev/null; then
  ok "The real source code change in the patch was rejected."
else
  bad "The actual change is lost." "The filter ate not only artifacts."
fi
# The test has not become "always empty": the patch is compiled and ready for Git.
if ( cd "$T13REPO" && git apply --check "$SB13.run/sandbox.patch" >/dev/null 2>&1 ); then
  ok "T13c patch applies to repository (filter did not break format)"
else
  bad "The patch T13c is not applicable." "The git apply --check check failed — the filter corrupted the patch."
fi

# The live input_cum accumulates (regression on dead code)
# The usage block followed a `continue` statement for events without signatures.
# instrument. turn_end — precisely such event, hence input_cum in live mode
# The counter has always been 0: it neither killed (and thus did not interfere) nor counted.
# The metric was hidden by the postflight gate, but the option for threshold inclusion is visible.
# It was a trap — turned on and silently failed.
head2 "The live input_cum accumulates (the counter is not dead)"
T14="$TMP/t14.jsonl"
cat > "$T14" <<'JSONL'
{"type":"turn_start"}
{"type":"tool_execution_start","toolName":"bash"}
{"type":"turn_end","message":{"stopReason":"stop","usage":{"input":1000,"cacheRead":9000,"cacheWrite":0}}}
{"type":"turn_start"}
{"type":"turn_end","message":{"stopReason":"stop","usage":{"input":2000,"cacheRead":8000,"cacheWrite":0}}}
JSONL
OUT=$(python3 "$WORKER/loop_guard.py" --jsonl "$T14" --trigger "$TMP/t14.trigger" \
        --max-tool-steps 0 --max-input-cum 1 --dry-run 2>&1)
T14SUM=$(printf '%s' "$OUT" | grep -oE 'budget of context: [0-9]+' | grep -oE '[0-9]+' || true)
if [ "${T14SUM:-0}" -eq 20000 ] 2>/dev/null; then
  ok "T14 counter incremented by both sessions: 2000 + 9000 + 2000 + 8000 = 20000"
else
  bad "The live counter T14 does not count." "Received '${T14SUM:-none}' (expected 20,000) — the usage block is again dead."
fi

# MAX_PEAK_CONTEXT is printed, not commented, as a formula.
# The defect mechanism: a threshold gate that reads comments, which is a placeholder.
# The guard is disabled, and the document asserts the existence of a threshold.
# Read the DECLARATION of the goal (the same ACCEPTANCE as in T5d): name is and in
# Comments on the line, so grep would find the formula, not the comment.
# The value is determined by the bash script, so the constant is $(( ... )).
# They are equally important: the test's outcome, not its form.
head2 "T15 MAX_PEAK_CONTEXT is reviewed in 117,303 (the threshold is set by formula, not 0)."
MPC_LINE=$(grep -E '^MAX_PEAK_CONTEXT=\$\{MAX_PEAK_CONTEXT:-' "$WORKER/dispatch.conf")
printf '%s\n' "$MPC_LINE" > "$TMP/t15.conf"
MPC=$( (unset MAX_PEAK_CONTEXT; source "$TMP/t15.conf" 2>/dev/null; printf '%s' "${MAX_PEAK_CONTEXT:-}") )
if [ "$MPC" = "117303" ]; then
  ok "T15 MAX_PEAK_CONTEXT=117303 (138336-8000-13033), peak-guard enabled"
else
  bad "T15 MAX_PEAK_CONTEXT=${MPC:-line not found} instead of 117303" \
      "The string assignment gives '${MPC:-no line}' — 0 indicates an active guard for a threshold comment."
fi

# F-20: Only successful announcement is acceptable (INFRA/packet-03)
# The gate rejected only stop=error, runner rejected everything except Stop: on three traces from
# Five gates called a successful run, which the runner called invalid. The rule
# Owner: Valid only if all six conditions are met, otherwise invalid_reason.
# Each rejection is built on one defect over the complete, finalized form, otherwise.
# The reason for rejection is masked by a preceding condition, and the token does not prove anything.
head2 "F-20: Only the announced success is acceptable; the reason for rejection is named."
# vgate <description> <file> <expectation> [gate arguments]
# Expected: 'valid' or exactly one machine token, invalid_reason.
vgate() {
  local desc="$1" f="$2" want="$3"; shift 3
  python3 "$WORKER/validity_gate.py" --jsonl "$f" --out "$TMP/vg.json" \
    --max-tool-steps 30 --max-input-cum 0 "$@" >/dev/null 2>&1
  local rc=$? got want_rc=3
  got=$(python3 -c "import json;d=json.load(open('$TMP/vg.json'));print('valid' if d['valid'] else d.get('invalid_reason') or 'NO_REASON')" 2>/dev/null || echo missing)
  [ "$want" = valid ] && want_rc=0
  if [ "$got" = "$want" ] && [ "$rc" -eq "$want_rc" ]; then
    ok "F20 $desc → $got"
  else
    bad "F20 $desc → $got (expected $want), rc=$rc"
  fi
}
# The goal: stop=stop, marker agent present, final assistant message_end received.
# No timeout. --pi-exit 0 explicitly passes: in 34 previous checks, it did not pass.
# The branch exit==0 passed trivially and nobody would have to run it.
# The test was conducted (the test appears to be completed but does not actually test).
mk_jsonl "$TMP/f20-ok.jsonl" 3 3000 3
vgate "The standard: declared stop, marker, final message_end, pi_exit = 0" \
  "$TMP/f20-ok.jsonl" valid --pi-exit 0
mk_jsonl "$TMP/f20-endonly.jsonl" 3 3000 3 ident stop assistant 1 end
vgate "agent_end, without agent_settled (second branch OR) → ready" \
  "$TMP/f20-endonly.jsonl" valid
mk_jsonl "$TMP/f20-timeout.jsonl" 3 3000 3
vgate "timeout in full form" "$TMP/f20-timeout.jsonl" timeout --timeout true
mk_jsonl "$TMP/f20-exit.jsonl" 3 3000 3
vgate "non-zero exit code on the full form → nonzero_exit" \
  "$TMP/f20-exit.jsonl" nonzero_exit --pi-exit 1
mk_jsonl "$TMP/f20-error.jsonl" 3 3000 3 ident error
vgate "The provider reported an error → error" "$TMP/f20-error.jsonl" error
mk_jsonl "$TMP/f20-aborted.jsonl" 3 3000 3 ident aborted
vgate "The provider has announced a rollback." "$TMP/f20-aborted.jsonl" aborted
mk_jsonl "$TMP/f20-tooluse.jsonl" 3 3000 3 ident toolUse
vgate "final during tool use → incomplete tool use" \
  "$TMP/f20-tooluse.jsonl" incomplete_tool_use
mk_jsonl "$TMP/f20-silent.jsonl" 3 3000 3 ident none
vgate "The reason for stopping is not reported." "$TMP/f20-silent.jsonl" unreported
mk_jsonl "$TMP/f20-nofinal.jsonl" 3 3000 3 ident stop toolResult 0
vgate "final message_end not from assistant and without usage → no_final_message" \
  "$TMP/f20-nofinal.jsonl" no_final_message
mk_jsonl "$TMP/f20-nomarker.jsonl" 3 3000 3 ident stop assistant 1 none
vgate "no terminating agent marker → truncated" "$TMP/f20-nomarker.jsonl" truncated
mk_jsonl "$TMP/f20-broken.jsonl" 3 3000 3 ident stop assistant 1 settled 1
vgate "Last line is not JSON (truncated record)" "$TMP/f20-broken.jsonl" truncated
mk_jsonl "$TMP/f20-loop.jsonl" 0 3000 3
vgate "no action → loop" "$TMP/f20-loop.jsonl" loop
mk_jsonl "$TMP/f20-budget.jsonl" 31 3000 3
vgate "Step count exceeds threshold → budget" "$TMP/f20-budget.jsonl" budget

# ── summary ─────────────────────────────────────────────────────────────────
printf '\n────────────────────────────────────────\n'
printf 'passed: %d   failed: %d\n' "$PASS" "$FAIL"
[ "$FAIL" -gt 0 ] && { printf 'failing:%s\n' "$FAILED_NAMES"; exit 1; }
exit 0
