#!/usr/bin/env python3
"""calibrate_xl.py — calibration of MAX_PEAK_CONTEXT based on the report of one XL run.

Input — report.json of one run (JSON document or JSONL events). Script no
Runs in the network and does not read ~/.pi. Missing field — refusal, not zero: unknown
It should not look like a measurement (AGENTS.md, rule 6).

Threshold is calculated by formula, not hardcoded:
    MAX_PEAK_CONTEXT = ceiling − max_output − int((ceiling − max_output) * 0.10)
For XL: 138336 − 8000 − 13033 = 117303.
"""
import argparse
import json
import sys

# Flowing in the stream — only turn_end: message_update goes to each delta-chunk
# (1289 on 10 turns), message_end comes with empty usage.
TURN_EVENT = "turn_end"
XL_CEILING = 138_336             # XL ceiling — owner's solution, not measurement
XL_OUTPUT_CEILING = 8_000        # Model output ceiling (maxTokens), NOT observed 365
RESERVE_FRACTION = 0.10          # Buffer after deducting the output ceiling
EXPECTED_XL_THRESHOLD = 117_303  # 138336 − 8000 − int(130336 * 0.10)
FIELDS = ("overhead_empty", "max_output", "peak_context", "peak_at_turn",
          "turns", "tool_steps", "wall_time")


class CalibrationError(RuntimeError):
    """Measurement did not take place; the reason must be named."""


def _as_turn(event):
    if "output" in event:
        return event
    message = event.get("message")
    if isinstance(message, dict) and isinstance(message.get("usage"), dict):
        return message["usage"]
    return event


def _turns(payload):
    events = payload.get("events")
    if isinstance(events, list):
        picked = [e for e in events if isinstance(e, dict) and e.get("type") == TURN_EVENT]
        if not picked:
            raise CalibrationError("no event in the flow turn_end")
        return [_as_turn(e) for e in picked]
    usage = payload.get("usage", payload)
    if isinstance(usage, dict):
        for key in ("turns", "turn_end", "messages"):
            value = usage.get(key)
            if isinstance(value, list):
                return [_as_turn(t) for t in value if isinstance(t, dict)]
    if isinstance(usage, list):
        return [_as_turn(t) for t in usage if isinstance(t, dict)]
    raise CalibrationError("report does not contain any event flow or move list")


def _context_of(turn):
    total = 0
    for key in ("input", "cacheRead", "cacheWrite"):
        value = turn.get(key)
        if not isinstance(value, int):
            return None
        total += value
    return total


def measure(payload):
    turns = _turns(payload)
    if not turns:
        raise CalibrationError("the report does not contain any session move")
    outputs, contexts = [], []
    for turn in turns:
        value = turn.get("output")
        if not isinstance(value, int):
            raise CalibrationError("the output field is missing or not an integer in at least one move")
        outputs.append(value)
        size = _context_of(turn)
        if size is None:
            raise CalibrationError("the context is not measured in at least one move")
        contexts.append(size)
    peak = max(contexts)
    wall = payload.get("wall_time", payload.get("wall_clock_seconds"))
    if not isinstance(wall, (int, float)):
        raise CalibrationError("the wall_time field is missing or not a number")
    steps = payload.get("tool_steps")
    if steps is None:
        steps = sum(1 for e in payload.get("events", [])
                    if isinstance(e, dict) and e.get("type") == "tool_execution_end")
        if not steps:
            raise CalibrationError("no tool_steps field, no tool_execution_end events: steps are not measured")
    if not isinstance(steps, int):
        raise CalibrationError("tool_steps field is not an integer")
    return {"overhead_empty": contexts[0], "max_output": max(outputs),
            "peak_context": peak, "peak_at_turn": contexts.index(peak) + 1,
            "turns": len(turns), "tool_steps": steps, "wall_time": wall}


def threshold(ceiling, max_output):
    """MAX_PEAK_CONTEXT = threshold − max_output − 10% of remainder. The number is calculated."""
    if max_output <= 0:
        raise CalibrationError("max_output should be positive")
    reserve = int((ceiling - max_output) * RESERVE_FRACTION)
    value = int(ceiling - max_output - reserve)
    if value <= 0:
        raise CalibrationError("threshold is not positive: threshold is less than max_output plus buffer")
    return value


def self_test():
    good = {"wall_time": 812.5, "tool_steps": 41, "usage": {"turns": [
        {"input": 1200, "cacheRead": 0, "cacheWrite": 0, "output": 900},
        {"input": 8000, "cacheRead": 50000, "cacheWrite": 12000, "output": 4000},
    ]}}
    got = measure(good)
    assert set(got) == set(FIELDS), got
    assert (got["max_output"], got["overhead_empty"], got["peak_context"],
            got["peak_at_turn"], got["turns"], got["tool_steps"],
            got["wall_time"]) == (4000, 1200, 70000, 2, 2, 41, 812.5), got
    computed = threshold(XL_CEILING, XL_OUTPUT_CEILING)
    if computed != EXPECTED_XL_THRESHOLD:
        print(f"FAIL: formula produced {computed}, expected {EXPECTED_XL_THRESHOLD} "
              f"(ceiling {XL_CEILING}, max_output 8000)", file=sys.stderr)
        return 1
    broken = [
        ({**good, "usage": {"turns": []}}, "no moves"),
        ({**good, "tool_steps": None}, "no tool_steps"),
        ({**good, "wall_time": None}, "no wall_time"),
        ({**good, "usage": {"turns": [
            {"input": 1, "cacheRead": 2, "cacheWrite": 3, "output": 1},
            {"input": 9, "cacheRead": 9, "output": 1}]}}, "incomplete set of counters"),
        ({**good, "usage": {"turns": [
            {"input": 1, "cacheRead": 2, "cacheWrite": 3, "output": None}]}},
         "output is missing"),
    ]
    for payload, why in broken:
        try:
            measure(payload)
        except CalibrationError:
            continue
        print(f"FAIL: {why} accepted as a measurement", file=sys.stderr)
        return 1
    try:
        threshold(1000, 2000)
    except CalibrationError:
        pass
    else:
        print("PROVA: threshold is less than max_output accepted", file=sys.stderr)
        return 1
    print("calibrate_xl: self-test OK")
    return 0


def _load(path):
    with open(path, encoding="utf-8") as handle:
        raw = handle.read()
    try:
        return json.loads(raw)
    except json.JSONDecodeError:
        try:
            events = [json.loads(line) for line in raw.splitlines() if line.strip()]
        except json.JSONDecodeError as exc:
            raise CalibrationError(f"line could not be parsed as JSON: {exc}") from exc
        if not events:
            raise CalibrationError("report is empty")
        return {"events": events}


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("report", nargs="?", help="JSON report of the run")
    ap.add_argument("--model", help="model identifier, for the report")
    ap.add_argument("--ceiling", type=int, default=XL_CEILING, help="context threshold")
    ap.add_argument("--self-test", action="store_true")
    args = ap.parse_args(argv)
    if args.self_test:
        return self_test()
    if not args.report:
        ap.error("need path to report or --self-test")
    try:
        payload = _load(args.report)
        got = measure(payload)
        limit = threshold(args.ceiling, XL_OUTPUT_CEILING)
    except (OSError, CalibrationError) as exc:
        print(f"failure: {exc}", file=sys.stderr)
        return 1
    out = {"model": args.model, "ceiling": args.ceiling,
           "reserve_fraction": RESERVE_FRACTION, **got, "MAX_PEAK_CONTEXT": limit}
    print(json.dumps(out, ensure_ascii=False, indent=2))
    if got["peak_context"] > limit:
        print(f"warning: measured peak {got['peak_context']} is above threshold {limit}",
              file=sys.stderr)
    return 0


if __name__ == "__main__":
    sys.exit(main())
