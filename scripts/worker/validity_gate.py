#!/usr/bin/env python3
"""validity_gate.py — exit 0 from pi does not mean success.

Owner rule (F-20): valid ONLY if declared success. Previously rejected
single stop=error, therefore a run that ended on toolUse proceeded as
good, while the runner was the same run that rejected (F-20, three out of five tracks).

Valid possible, only if ALL six conditions:
  1. stop_reason_last == "stop"    provider clearly announced a successful stop
  2. pi_exit == 0                   process completed without error
  3. timeout == false               timeout does not declare success
  4. final message_end is: last — role=assistant and message.usage
  5. track not interrupted: last line — valid JSON and there is agent_end
     or agent_settled
  6. loop and budget (thresholds in dispatch.conf):
     tool_steps == 0                  (worker did not perform any actions)
     turns < 2                        (less than two turns — non-substantial work)
     tool_steps > MAX_TOOL_STEPS      (budget of steps exhausted)
     input_cum > MAX_INPUT_CUM        (context budget exhausted)

Refusal is called MACHINE TOKEN in invalid_reason (no spaces: value goes
in metrics.json and read by tools), the first one to trigger in the packet order.
reasons remain a detailed list for a person.

Return code: 0 — valid, 3 — invalid (packet is returned, not merged).
Additional (informative) checks for the presence of STATUS/FILES/TEST/EVIDENCE.
"""
import argparse
import json
import re
import sys

TAIL = re.compile(r'^\s*(STATUS|FILES|TEST|EVIDENCE):', re.M)
END_MARKERS = ('agent_end', 'agent_settled')


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument('--jsonl', required=True)
    ap.add_argument('--out', default='')
    ap.add_argument('--pi-exit', type=int, default=0)
    ap.add_argument('--timeout', default='false')
    # Budget thresholds (0 = disabled). Origin: session #2, 3 out of 10
    # runs went into repeat on 480–790k input with window 46112 — this is ~17 full
    # contexts in a row, and neither consec-guard nor post-factum this did not catch.
    ap.add_argument('--max-tool-steps', type=int, default=0)
    ap.add_argument('--max-input-cum', type=int, default=0)
    a = ap.parse_args()

    turns = tool_steps = 0
    stop = None
    input_cum = 0
    text = []
    last_role = None
    last_usage = False
    end_marker = False
    tail_json = True   # Last non-empty line of the file is a valid JSON?
    try:
        with open(a.jsonl, errors='replace') as fh:
            for line in fh:
                line = line.strip()
                if not line:
                    continue
                try:
                    ev = json.loads(line)
                    tail_json = True
                except json.JSONDecodeError:
                    tail_json = False
                    continue
                t = ev.get('type')
                if t in END_MARKERS:
                    end_marker = True
                if t == 'tool_execution_start':
                    tool_steps += 1
                elif t == 'turn_end':
                    msg = ev.get('message') or {}
                    if msg.get('stopReason'):
                        stop = msg.get('stopReason')
                    u = msg.get('usage') or {}
                    if isinstance(u, dict):
                        input_cum += int(u.get('input', 0) or 0) + \
                                    int(u.get('cacheRead', 0) or 0) + \
                                    int(u.get('cacheWrite', 0) or 0)
                    c = msg.get('content')
                    if isinstance(c, list):
                        for b in c:
                            if isinstance(b, dict) and b.get('type') == 'text':
                                text.append(b.get('text') or '')
                elif t == 'message_end':
                    turns += 1
                    m = ev.get('message') or {}
                    u2 = m.get('usage')
                    # Only the LAST message_end: assistant's responses above are resolved
                    # The flow run is not closed, the last one is closed.
                    last_role = m.get('role')
                    last_usage = isinstance(u2, dict) and bool(u2)
    except OSError as exc:
        print('VALIDITY GATE: jsonl unavailable: %s' % exc, file=sys.stderr)
        print(json.dumps({'valid': False, 'reason': 'jsonl_unreadable'}, indent=1))
        return 3

    timeout = str(a.timeout).lower() in ('true', '1', 'yes')
    over_steps = a.max_tool_steps > 0 and tool_steps > a.max_tool_steps
    over_input = a.max_input_cum > 0 and input_cum > a.max_input_cum
    # First triggered in packet order. Order is not cosmetic: u
    # «Invalid» without reason has no form, but listing reasons reads the instrumentation.
    reason = None
    if timeout:
        # Timeout rejected only the run, dead before the first step; going in
        # Timeout during work considered a success. Success timeout does not declare.
        reason = 'timeout'
    elif stop == 'error':
        reason = 'error'
    elif stop == 'aborted':
        reason = 'aborted'
    elif stop == 'toolUse':
        # Provider stopped in the middle of tool work: step not closed.
        reason = 'incomplete_tool_use'
    elif stop != 'stop':
        # Reason not declared (None, maxTokens, …). Silence — unannounced success:
        # Provider's silence and its agreement are indistinguishable if the latter is not named.
        reason = 'unreported'
    elif last_role != 'assistant' or not last_usage:
        # Final assistant response with no usage — nothing to present, all
        # Previous steps might have ended mid-way.
        reason = 'no_final_message'
    elif not tail_json or not end_marker:
        # The track could have been cut off: either the last line is not JSON, or
        # the closing marker of the agent's flow is entirely absent.
        reason = 'truncated'
    elif tool_steps == 0 or turns < 2:
        reason = 'loop'
    elif over_steps or over_input:
        reason = 'budget'
    elif a.pi_exit != 0:
        reason = 'nonzero_exit'

    reasons = []
    if stop == 'error':
        reasons.append('stop_reason=error')
    if tool_steps == 0:
        reasons.append('tool_steps=0')
    if turns < 2:
        reasons.append('turns<2')
    if timeout and turns < 2:
        reasons.append('timeout_before_content')
    if over_steps:
        reasons.append('budget:tool_steps=%d>%d' % (tool_steps, a.max_tool_steps))
    if over_input:
        reasons.append('budget:input_cum=%d>%d' % (input_cum, a.max_input_cum))
    if reason and not reasons:
        reasons.append(reason)

    res = {
        'valid': not reasons and reason is None,
        'reasons': reasons,
        'invalid_reason': reason,
        'pi_exit': a.pi_exit,
        'stop_reason_last': stop,
        'turns': turns,
        'tool_steps': tool_steps,
        'timeout': timeout,
        'total_input_cum': input_cum,
        'max_tool_steps': a.max_tool_steps,
        'max_input_cum': a.max_input_cum,
        'tail_ok': bool(TAIL.search('\n'.join(text))),
    }
    if a.out:
        with open(a.out, 'w') as fh:
            json.dump(res, fh, indent=1, ensure_ascii=False)
    print('VALIDITY GATE: %s (pi_exit=%s stop=%s turns=%d steps=%d input_cum=%d%s%s)'
          % ('VALID' if res['valid'] else 'INVALID -> packet returned',
             a.pi_exit, stop, turns, tool_steps, input_cum,
             '' if reason is None else ' reason=%s' % reason,
             '' if res['tail_ok'] else ' [STATUS/... tail not found]'))
    if reasons:
        print('  reasons: %s' % ', '.join(reasons))
    return 0 if res['valid'] else 3


if __name__ == '__main__':
    sys.exit(main())
