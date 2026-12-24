"""Arithmetic of run: summing rows `test result` and the final classification.

A separate module, because it is a different subject than parsing commands: there is none
argv, none packets, none sandboxes — only output strings and a rule by which they
result in a verdict.

The rule for which the module is separated: `filtered > 0` itself does not weaken
the result. The command, which has selected a subset and performed part of it, checked exactly this
subset. Only `passed == 0` — nothing was done, and the ‘green’
return code does not prove anything.

No line of output is ever counted twice and no line is ever lost: all is taken.
`test result:`, because taking the first or last gave a false result.
"""

from __future__ import annotations

import re
import sys


RESULT_LINE = re.compile(
    r"test result:\s*(?P<verdict>ok|FAILED)\.\s+"
    r"(?P<passed>\d+)\s+passed;\s+"
    r"(?P<failed>\d+)\s+failed;\s+"
    r"(?P<ignored>\d+)\s+ignored;\s+"
    r"(?P<measured>\d+)\s+measured;\s+"
    r"(?P<filtered>\d+)\s+filtered out"
)

PASS = "PASS"
FAIL = "FAIL"
INCONCLUSIVE_ZERO_EXECUTED = "INCONCLUSIVE_ZERO_EXECUTED"
INCONCLUSIVE_NO_RESULT = "INCONCLUSIVE_NO_RESULT"
DISCOVERY_FAILED = "DISCOVERY_FAILED"


def parse_result_lines(text: str) -> dict[str, int]:
    """Sum all lines `test result:`.

    Each physical line is counted exactly once, so repeating the same line
    twice in the output is counted twice — as it actually was. It is not possible
    to take the first or last line separately: this would lose the other binaries.
    """
    totals = {
        "passed": 0,
        "failed": 0,
        "ignored": 0,
        "measured": 0,
        "filtered": 0,
        "result_lines": 0,
    }
    for line in text.splitlines():
        found = RESULT_LINE.search(line)
        if not found:
            continue
        totals["result_lines"] += 1
        totals["passed"] += int(found.group("passed"))
        totals["failed"] += int(found.group("failed"))
        totals["ignored"] += int(found.group("ignored"))
        totals["measured"] += int(found.group("measured"))
        totals["filtered"] += int(found.group("filtered"))
    return totals


def classify(
    totals: dict[str, int],
    exit_code: int,
    timed_out: bool,
    selected_by_list: int | None,
) -> str:
    """Summary according to the briefing rules.

    `filtered > 0` by itself does not weaken the result: the command, which extracted a subset
    and executed part, checked exactly this subset. Only weakens
    `passed == 0` — then nothing is done, and the "green" code proves nothing.
    """
    if timed_out:
        return FAIL
    if exit_code != 0:
        return FAIL
    if totals["failed"] > 0:
        return FAIL
    if selected_by_list is not None and selected_by_list == 0 and totals["result_lines"] == 0:
        return DISCOVERY_FAILED
    if totals["result_lines"] == 0:
        return INCONCLUSIVE_NO_RESULT
    if totals["passed"] == 0 and (totals["filtered"] > 0 or selected_by_list == 0):
        return INCONCLUSIVE_ZERO_EXECUTED
    if totals["passed"] > 0:
        return PASS
    return INCONCLUSIVE_NO_RESULT


def aggregate(exit_code: int, timed_out: bool) -> int:
    """Accept the output of the run on stdin and print the result."""
    text = sys.stdin.read()
    totals = parse_result_lines(text)
    # Discovery here was not performed, so the honest answer is 'unknown', that is
    # null. Inserting the number extracted from the line would be to give a guess
    # measurement: at result_lines == 0 such zero would give false DISCOVERY_FAILED
    # instead of honest INCONCLUSIVE_NO_RESULT.
    selected: int | None = None
    verdict = classify(totals, exit_code, timed_out, selected)

    print(f"EXIT_CODE={exit_code}")
    print(f"TIMED_OUT={str(timed_out).lower()}")
    print(f"RESULT_LINES={totals['result_lines']}")
    print(f"PASSED={totals['passed']}")
    print(f"FAILED={totals['failed']}")
    print(f"IGNORED={totals['ignored']}")
    print(f"MEASURED={totals['measured']}")
    print(f"FILTERED={totals['filtered']}")
    print(f"SELECTED_BY_LIST={'null' if selected is None else selected}")
    print(f"CLASS={verdict}")
    return 0
