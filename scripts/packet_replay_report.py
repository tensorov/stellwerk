"""Gate driver: one run of the tool across all packets and recording the result.

Separate module, because it is a different subject than execution. There is no parsing here
packets, no semantics of commands, no timeout: only bypass, accumulation of records and printing
two artifacts. The "can-run" check has already been performed in the executor, and to repeat
It would mean getting two places where the same thing is decided.

Rules that the driver is obligated to follow:

* sequential run: one packet at a time, no parallelism;
* each packet gives exactly one record, even if the command was never executed at all, —
  Otherwise, "not completed" cannot be distinguished from "forgotten";
* numbers are not written: how many packets and commands are found, it is output from the fact, because
  that the new packet is obligated to change these numbers, not to refute the constant;
* report — observation, not a verdict: detected defect is listed, but not
  fixed during the run.
"""

from __future__ import annotations

import json
import subprocess
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from packet_replay_run import run_command
from packet_replay_aggregate import PASS
from packet_replay_render import render_markdown, write_markdown
from packet_replay_validate import load_metadata, metadata_index

# Where artifacts are stored. The report is an observation of the run, so it is not counted
# as part of the checked tree and does not end up in the sandbox.
REPORT_MD = Path(".night") / "PACKET_REPLAY_REPORT.md"
REPORT_JSON = Path(".night") / "packet-replay.json"

DEFAULT_TIMEOUT = 300.0

TOOL_VERSION = "packet-replay/1.0"


def toolchain() -> dict[str, str]:
    """Versions of the tools used for measurement. Without them, the report is not reproducible"""
    found = {}
    for name, argv in (
        ("cargo", ["cargo", "--version"]),
        ("rustc", ["rustc", "--version"]),
        ("python3", ["python3", "--version"]),
        ("git", ["git", "--version"]),
    ):
        try:
            out = subprocess.run(argv, capture_output=True, text=True, check=False, timeout=30)
            found[name] = (out.stdout or out.stderr).strip().splitlines()[0]
        except (OSError, subprocess.SubprocessError, IndexError):
            found[name] = "unknown"
    return found


def run_pass(
    rows: list[dict[str, str]],
    sandbox: Path,
    timeout: float = DEFAULT_TIMEOUT,
    only: str = "",
) -> list[dict]:
    """Run commands one by one per packet and return records.

    `only` Limits passage to one milestone — this is a restriction of the report, not a weakening
    of the execution rules: everything executed is still executed in the sandbox.
    """
    packages, _ = metadata_index(load_metadata())
    records = []
    for row in rows:
        if only and row["milestone"] != only:
            continue
        record = run_command(row["command"], packages, sandbox, timeout)
        record["milestone"] = row["milestone"]
        record["packet_id"] = row["packet_id"]
        records.append(record)
    return records


def summarize(records: list[dict]) -> dict[str, object]:
    """Counters by verdict. All — from actual records, none is manually set."""
    by_verdict: dict[str, int] = {}
    executed = 0
    for record in records:
        verdict = str(record.get("verdict") or "NO")
        by_verdict[verdict] = by_verdict.get(verdict, 0) + 1
        if record.get("exit_code") is not None or record.get("totals"):
            executed += 1
    return {
        "total": len(records),
        "executed": executed,
        "not_executed": len(records) - executed,
        "by_verdict": dict(sorted(by_verdict.items())),
    }


def notable(records: list[dict]) -> dict[str, list[dict]]:
    """Distribute non-PASS by reasons. Each defect — with a packet and machine verdict."""
    buckets: dict[str, list[dict]] = {
        "errors": [],
        "empty_selection": [],
        "unsupported": [],
        "passed": [],
    }
    for record in records:
        verdict = str(record.get("verdict") or "")
        item = {
            "milestone": record.get("milestone", ""),
            "packet_id": record.get("packet_id", ""),
            "command": record.get("command", ""),
            "verdict": verdict,
            "reason": record.get("reason", ""),
        }
        if verdict == PASS:
            buckets["passed"].append(item)
        elif verdict.startswith("UNSUPPORTED") or verdict == "RECURSION":
            buckets["unsupported"].append(item)
        elif verdict.startswith("INCONCLUSIVE") or verdict == "DISCOVERY_FAILED":
            buckets["empty_selection"].append(item)
        else:
            buckets["errors"].append(item)
    return buckets


def to_json(
    records: list[dict],
    commit: str,
    started: float,
    sandbox: Path,
    inventory_counts: dict[str, int],
) -> dict:
    """Full run record. Everything in the report comes from here."""
    return {
        "tool": TOOL_VERSION,
        "tested_commit": commit,
        "started_at": started,
        "finished_at": time.time(),
        "duration_s": round(time.time() - started, 1),
        "sandbox": str(sandbox),
        "toolchain": toolchain(),
        "inventory": inventory_counts,
        "summary": summarize(records),
        "notable": notable(records),
        "records": records,
    }


def write_json(path: Path, payload: dict) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(
        json.dumps(payload, ensure_ascii=False, indent=2, sort_keys=False) + "\n",
        encoding="utf-8",
    )


def inventory_counts(root: Path) -> dict[str, int]:
    """Counters for plan parsing for the report. From actual walkthrough, not from constant."""
    from packet_replay import canonical_files, read_fields

    counts = {"total": 0, "parsed": 0, "no_command": 0, "parse_error": 0}
    for path in canonical_files(root):
        counts["total"] += 1
        fields, problems = read_fields(path)
        if problems:
            counts["parse_error"] += 1
        elif fields.get("test", ""):
            counts["parsed"] += 1
        else:
            counts["no_command"] += 1
    return counts


def replay(args) -> int:
    """Full run: sandbox, recordings by packet, two artifacts.

    The order is exactly this: the sandbox is built before the scan, because the run is
    required to go on an isolated copy of the commit that is checked. Artifacts are written after
    the run, not during, — otherwise a interrupted run would leave a report that
    appears completed.
    """
    from packet_replay import WORKSPACE, collect_rows
    from packet_replay_execute import make_sandbox, sandbox_report

    sandbox = make_sandbox(WORKSPACE)
    print(sandbox_report(sandbox))

    started = time.time()
    commit = subprocess.run(
        ["git", "rev-parse", "HEAD"],
        cwd=WORKSPACE,
        capture_output=True,
        text=True,
        check=False,
    ).stdout.strip()

    records = run_pass(collect_rows(args.root), sandbox, args.timeout, args.only)
    payload = to_json(records, commit, started, sandbox, inventory_counts(args.root))

    print(f"RECORDS={len(records)}")
    print(f"COMMIT={commit}")
    if args.report:
        write_json(WORKSPACE / REPORT_JSON, payload)
        write_markdown(WORKSPACE / REPORT_MD, payload)
        print(f"REPORT_MD={REPORT_MD}")
        print(f"REPORT_JSON={REPORT_JSON}")
    return 0
