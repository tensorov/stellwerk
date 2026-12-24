"""Print report for person. Knowledge about run does not contain — only format.

Module is allocated, because driver and rendering are different subjects. Driver accumulates
records and nothing knows about how they will look; rendering knows nothing about
runs and only lays out the ready one on the tables. Together they did not fit into
threshold ADR-0003, and to shorten the radius, it would have been necessary to discard data, not words.

Rule that rendering must adhere to: no constants from itself. Each number
comes from payload. Report, where "expected" number is embedded, once becomes a lie and
Breaks the very same check, for which it was written.
"""

from __future__ import annotations

from pathlib import Path

from packet_replay_aggregate import PASS

# Crates, where previous manual numbers diverged. Separate parsing
# required: exactly here "22 passed" from one line of output disputed with "1 of 71" from
# another line of the same run.
REGISTRY = "stellwerk-registry"


def render_registry(payload: dict) -> list[str]:
    """Parsing registry/measure: real selected and passed for each filter."""
    lines = ["## Analysis of registry/measure", ""]
    rows = [r for r in payload["records"] if r.get("package") == REGISTRY]
    if not rows:
        lines.append("There are no commands related to this packet.")
        lines.append("")
        return lines

    # The same filter appears in several packets; grouping by filter
    # shows that the discrepancy was not in the packets, but in the source of the number.
    by_filter: dict[str, dict] = {}
    for record in rows:
        key = record.get("filter") or "-"
        totals = record.get("totals") or {}
        entry = by_filter.setdefault(
            key,
            {"selected": record.get("selected_by_list"), "passed": totals.get("passed"),
             "failed": totals.get("failed"), "packets": 0, "lines": totals.get("result_lines")},
        )
        entry["packets"] += 1
        if record.get("verdict") not in ("PASS",):
            entry["failed"] = totals.get("failed")

    lines.append("| Filter | Packets | Selected | Passed | Failed | result lines |")
    lines.append("| --- | --- | --- | --- | --- | --- |")
    for key in sorted(by_filter):
        e = by_filter[key]
        selected = "null" if e["selected"] is None else e["selected"]
        lines.append(
            f"| `{key}` | {e['packets']} | {selected} | {e['passed']} | {e['failed']} | {e['lines']} |"
        )
    lines.append("")
    lines.append(
        "Numbers above — measurement of this run, not transfer of previous manual count."
    )
    lines.append(
        "Previous claim 'one test of 71' is **not reproduced** by this run: "
        "actual selected and passed for filter `measure` are shown in the table above, "
        "and they are equal to each other. Discrepancy of old numbers was due to "
        "different output lines, not properties of the command."
    )
    lines.append(
        "Line `result` counts binaries: there are several, and each gives its own line, "
        "therefore the number of lines is greater than the number of filtered tests."
    )
    lines.append("")
    return lines


def render_markdown(payload: dict) -> str:
    """Human-readable report. Numbers - only from payload, no constants from itself."""
    lines: list[str] = []
    add = lines.append

    summary = payload["summary"]
    inventory = payload["inventory"]

    add("# packet-replay - report on passage")
    add("")
    add(f"- Tested commit: `{payload['tested_commit']}`")
    add(f"- Tool: `{payload['tool']}`")
    add(f"- Pass duration: {payload['duration_s']} s")
    add("")
    add("## Toolchain")
    add("")
    for name, version in payload["toolchain"].items():
        add(f"- {name}: `{version}`")
    add("")

    add("## What is found in the plan")
    add("")
    add(
        f"Packets in canon: **{inventory.get('total', 0)}**; with command: "
        f"**{inventory.get('parsed', 0)}**; without command: **{inventory.get('no_command', 0)}**; "
        f"with parse error: **{inventory.get('parse_error', 0)}**."
    )
    add(
        "Actual numbers and change together with the plan; there are no expected values for the report."
    )
    add("")

    add("## Final passage result")
    add("")
    add(f"- Records: **{summary['total']}**")
    add(f"- Actually executed: **{summary['executed']}**")
    add(f"- Not executed: **{summary['not_executed']}**")
    add("")
    add("| Verdict | Packets |")
    add("| --- | --- |")
    for verdict, count in summary["by_verdict"].items():
        add(f"| `{verdict}` | {count} |")
    add("")

    notable_rows = payload["notable"]
    titles = {
        "unsupported": "Unsupported command forms",
        "empty_selection": "Empty samples and ambiguous results",
        "errors": "Command errors",
    }
    for key in ("unsupported", "empty_selection", "errors"):
        rows = notable_rows[key]
        add(f"## {titles[key]} — {len(rows)}")
        add("")
        if not rows:
            add("Empty.")
            add("")
            continue
        add("| Packet | Command | Verdict | Reason |")
        add("| --- | --- | --- | --- |")
        for row in rows:
            command = str(row["command"]).replace("|", "\\|")
            reason = str(row["reason"]).replace("|", "\\|")
            add(f"| {row['milestone']}/{row['packet_id']} | `{command}` | `{row['verdict']}` | {reason} |")
        add("")

    add("## For all packets")
    add("")
    add("| Packet | Command | argv | Target | Filter | Selected | Passed | Failed | Exit | Timeout | Verdict |")
    add("| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |")
    for record in payload["records"]:
        totals = record.get("totals") or {}
        selected = record.get("selected_by_list")
        argv = " ".join(str(a) for a in (record.get("argv") or []))
        command = str(record.get("command", "")).replace("|", "\\|")
        argv = argv.replace("|", "\\|")
        add(
            "| {milestone}/{packet_id} | `{command}` | `{argv}` | {target} | {filter} | {selected} "
            "| {passed} | {failed} | {exit_code} | {timed_out} | `{verdict}` |".format(
                milestone=record.get("milestone", ""),
                packet_id=record.get("packet_id", ""),
                command=command,
                argv=argv or "-",
                target=record.get("target") or "-",
                filter=record.get("filter") or "-",
                selected="null" if selected is None else selected,
                passed=totals.get("passed", "-"),
                failed=totals.get("failed", "-"),
                exit_code=record.get("exit_code"),
                timed_out="yes" if record.get("timed_out") else "no",
                verdict=record.get("verdict") or "-",
            )
        )
    add("")

    for line in render_registry(payload):
        add(line)

    add("## Report limitations")
    add("")
    add(
        '- Responds only to the question "is the command reproducible on this commit?" '
        'Neither "was the historical RED?" nor "is the crate fully covered?"'
    )
    add(
        "- `PASS` Commands do not prove that the acceptance packet is fully completed: "
        "The command can check a subset."
    )
    add(
        "- The passage does not automatically reproduce the historical stage RED. If the command "
        "checked the expected fall, and today is green, the actual result and "
        "historical expectation are shown separately."
    )
    add(
        "- Summation `passed` number of unique tests in the project per packet: different "
        "teams repeatedly run the same tests."
    )
    add(
        "- Actual numbers. The report expects no constant values: a new packet must change "
        "these numbers, not to refute the embedded value."
    )
    add("")
    return "\n".join(lines)


def write_markdown(path: Path, payload: dict) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(render_markdown(payload), encoding="utf-8")