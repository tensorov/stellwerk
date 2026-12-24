#!/usr/bin/env python3
"""loop_guard.py — live interruption of loop repetition in worker layer.

Threshold is configurable (LOOP_CONSEC_LIMIT, default 20). Upon N+1 identical
tool-calls in a row (tool + normalized args) — SIGTERM to worker process,
then SIGKILL after LOOP_KILL_AFTER seconds. Marker: <run>/loop_guard.json.

Origin: .ablation-solpi (SoL-Pi ablation) — qwen3.6 went into a cycle on
packet-07a (104 identical grep in a row out of 166 steps). The requirement is fixed in
.stellwerk/FINDINGS.md F-2026-09-26-01.
"""
import argparse
import json
import os
import signal
import sys
import time


def signature(obj):
    if obj.get('type') != 'tool_execution_start':
        return None
    args = obj.get('args') or {}
    norm = json.dumps(args, sort_keys=True, ensure_ascii=False, separators=(',', ':'))
    return '%s|%s' % (obj.get('toolName') or '?', ' '.join(norm.split()))


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument('--jsonl', required=True)
    ap.add_argument('--trigger', required=True)
    ap.add_argument('--pid', type=int, default=0)
    ap.add_argument('--consec-limit', type=int, default=20)
    ap.add_argument('--total-limit', type=int, default=0)
    ap.add_argument('--kill-after', type=int, default=10)
    ap.add_argument('--interval', type=float, default=1.5)
    # Budget thresholds: catching what consec-guard allows —
    # long run with VARIOUS calls (real mode failure of qwen in session #2).
    ap.add_argument('--max-tool-steps', type=int, default=0)
    ap.add_argument('--max-input-cum', type=int, default=0)
    ap.add_argument('--dry-run', action='store_true')
    a = ap.parse_args()

    if a.dry_run:
        consec = last = 0
        totals = {}
        cm = tm = 0
        wc = wt = None
        with open(a.jsonl, errors='replace') as fh:
            for line in fh:
                line = line.strip()
                if not line:
                    continue
                try:
                    obj = json.loads(line)
                except json.JSONDecodeError:
                    continue
                s = signature(obj)
                if s is None:
                    continue
                consec = consec + 1 if s == last else 1
                last = s
                totals[s] = totals.get(s, 0) + 1
                if consec > cm:
                    cm, wc = consec, s
                if totals[s] > tm:
                    tm, wt = totals[s], s
        # In dry-run, total steps are counted across the entire file, not sequentially.
        total_steps = 0
        total_input = 0
        with open(a.jsonl, errors='replace') as fh:
            for line in fh:
                line = line.strip()
                if not line:
                    continue
                try:
                    o = json.loads(line)
                except json.JSONDecodeError:
                    continue
                if o.get('type') == 'tool_execution_start':
                    total_steps += 1
                elif o.get('type') == 'turn_end':
                    u = ((o.get('message') or {}).get('usage') or {})
                    if isinstance(u, dict):
                        total_input += int(u.get('input', 0) or 0) + \
                                       int(u.get('cacheRead', 0) or 0) + \
                                       int(u.get('cacheWrite', 0) or 0)
        over_steps = a.max_tool_steps > 0 and total_steps > a.max_tool_steps
        over_input = a.max_input_cum > 0 and total_input > a.max_input_cum
        fired = (cm > a.consec_limit or (a.total_limit > 0 and tm > a.total_limit)
                 or over_steps or over_input)
        if over_steps:
            print('   budget of steps: %d > %d' % (total_steps, a.max_tool_steps))
        if over_input:
            print('   budget of context: %d > %d' % (total_input, a.max_input_cum))
        print('dry-run: consec_max=%d total_max=%d limit=%d → %s'
              % (cm, tm, a.consec_limit, 'WORKS' if fired else 'will not work'))
        if fired and cm > a.consec_limit:
            print('   subtask: %s x%d' % ((wc if isinstance(wc, str) else '-')[:70], cm))
        if fired and a.total_limit > 0 and tm > a.total_limit:
            print('   total: %s x%d' % ((wt if isinstance(wt, str) else '-')[:70], tm))
        return 0 if fired else 1

    offset = 0
    consec = last = 0
    seen_steps = 0
    input_cum = 0
    totals = {}
    while True:
        time.sleep(a.interval)
        try:
            size = os.path.getsize(a.jsonl)
            if size < offset:
                offset = 0
            if size == offset:
                continue
            with open(a.jsonl, errors='replace') as fh:
                fh.seek(offset)
                buf = fh.read()
                offset = fh.tell()
        except OSError:
            continue
        for line in buf.splitlines():
            line = line.strip()
            if not line:
                continue
            try:
                obj = json.loads(line)
            except json.JSONDecodeError:
                continue
            # Usage accounting is EXERTED BEFORE early continue. turn_end is not
            # due to tool call, so signature() for it gives None and
            # the entire block below was DEAD: live input_cum always remained 0.
            # As a metric it did not manifest (it is counted by postflight), but
            # option to re-enable was a trap: enable - silently not
            # it triggered.
            if obj.get('type') == 'turn_end':
                u = ((obj.get('message') or {}).get('usage') or {})
                if isinstance(u, dict):
                    input_cum += int(u.get('input', 0) or 0) + \
                                 int(u.get('cacheRead', 0) or 0) + \
                                 int(u.get('cacheWrite', 0) or 0)
            s = signature(obj)
            if s is None:
                continue
            seen_steps += 1
            consec = consec + 1 if s == last else 1
            last = s
            totals[s] = totals.get(s, 0) + 1
            hit = None
            # OWNER'S DECISION: input_cum EXCLUDED FROM THE CONDITIONS OF MURDER.
            # Observed runtime data showed that counter classes
            # does not separate: cacheRead — ~80% metrics, for "stuck" traces
            # 521904/454832 vs legitimate 519808 (difference <1%), spread
            # same work 2x, and threshold 400000 cuts legitimate run
            # canary (655622, accept.sh: ACCEPTED). Protects against getting stuck
            # steps, guard on identical calls, wall-clock timeout and gates
            # qualities. The input_cum branch is saved as an EXPLICIT OPTION: works
            # only when MAX_INPUT_CUM > 0, default is dead.
            if a.max_tool_steps > 0 and seen_steps > a.max_tool_steps:
                hit = 'budget:tool_steps=%d>%d' % (seen_steps, a.max_tool_steps)
            elif a.max_input_cum > 0 and input_cum > a.max_input_cum:
                hit = 'budget:input_cum=%d>%d' % (input_cum, a.max_input_cum)
            if consec > a.consec_limit:
                hit = 'consecutive=%d' % consec
            elif a.total_limit > 0 and totals[s] > a.total_limit:
                hit = 'total=%d' % totals[s]
            if hit:
                with open(a.trigger, 'w') as tf:
                    json.dump({'reason': 'FAILED(budget)' if 'budget' in hit else 'FAILED(loop)',
                           'trigger': hit, 'signature': s[:200],
                               'tool_steps_seen': sum(totals.values()),
                               'consec_limit': a.consec_limit}, tf, indent=1)
                sys.stderr.write('LOOP_GUARD: %s (%s)\n' % (hit, s[:90]))
                globals()['_BUDGET'] = hit
                if a.pid:
                    for sig, delay in ((signal.SIGTERM, 0), (signal.SIGKILL, a.kill_after)):
                        if delay:
                            time.sleep(delay)
                        try:
                            os.kill(a.pid, sig)
                        except OSError:
                            pass
                return 0
    return 0


if __name__ == '__main__':
    sys.exit(main())
