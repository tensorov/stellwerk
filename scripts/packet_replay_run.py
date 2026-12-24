"""Executor: the only place where something is run.

A separate module because it is a different subject than parsing and semantics. There are
neither printed reports nor existence checks for package: only converting the command line
string into argv, running with a timeout and counting what the command is about to execute.

Division with `packet_replay_validate` Intentional and non-duplicate: validator responds
'what the command means' and argv does not return, executor — 'can this list be executed
exactly'. Therefore, unknown flags are rejected here, not silently passed.
"""

from __future__ import annotations

import os
import re
import shlex
import signal
import subprocess
import time
from pathlib import Path

RECURSION = "RECURSION"
REPLAY_SCRIPT = "packet_replay.py"

UNSUPPORTED = "UNSUPPORTED_COMMAND"

# Flags that do not require a value. Everything that is not present here is rejected: unknown flags
# Means that the command may mean something else than what we think.
BARE_FLAGS = frozenset({
    "--lib", "--bins", "--tests", "--all-targets", "--doc", "--no-run",
    "--workspace", "--all", "--quiet", "--verbose", "--nocapture", "--color",
    "--locked", "--offline", "--no-fail-fast", "--include-ignored", "--release",
})

# Flags that must be followed by a value.
VALUE_FLAGS = frozenset({"-p", "--package", "--test", "--bin", "--features", "--exclude"})

# Parameters that change the configuration or location of assembly: their presence makes the result unsuitable for checking this workspace.
# unfit for testing this specific workspace.
FORBIDDEN_FLAGS = frozenset(
    {"--manifest-path", "--config", "--target-dir", "--lockfile-path", "-Z"}
)

# The line that libtest marks as the test name in the output `--list`.
LISTED_TEST = re.compile(r":\s*test$")


def refuse_recursion(argv: list[str]) -> str:
    """Reason for refusal, if the command runs the replay. An empty line is allowed."""
    for token in argv:
        if REPLAY_SCRIPT in token:
            return f"{RECURSION}: command contains packet_replay.py itself"
    return ""


def build_run_argv(command: str) -> tuple[list[str], str]:
    """Build argv for execution or state the reason for refusal.

    Returns a pair: the list of arguments and an empty string, or an empty list and
    reason. Refusal is always stated: silently missed unknown flag — this is launch
    of something different from what is written in the package.
    """
    try:
        argv = shlex.split(command)
    except ValueError as exc:
        return [], f"arguments could not be parsed: {exc}"
    if not argv:
        return [], "empty command"

    reason = refuse_recursion(argv)
    if reason:
        return [], reason

    index = 2 if argv[0] == "cargo" and len(argv) > 1 and argv[1] == "test" else 0
    if index == 0:
        return [], "not a cargo test family"

    while index < len(argv):
        token = argv[index]
        if token == "--":
            break
        if token in FORBIDDEN_FLAGS:
            return [], f"flag {token} changes configuration or the sandbox"
        if token in VALUE_FLAGS:
            if index + 1 >= len(argv):
                return [], f"flag {token} requires a value"
            index += 2
            continue
        if token.startswith("--") and "=" in token:
            name = token.split("=", 1)[0]
            if name in VALUE_FLAGS or name in BARE_FLAGS:
                index += 1
                continue
            return [], f"unknown flag {name}"
        if token.startswith("-"):
            if token not in BARE_FLAGS:
                return [], f"unknown flag {token}"
            index += 1
            continue
        index += 1

    return argv, ""


def discovery_argv(argv: list[str]) -> list[str]:
    """The same selection, but with `--list`: selection conditions must remain.

    `--` It ends with libtest, not cargo, to get the flag: otherwise test selection
    changes to packet selection and discovery measures the wrong selection.
    """
    return list(argv) + ["--", "--list"]


def count_listed(text: str) -> int | None:
    """Number of tests from the output `--list`, or None, if the output is not parseable.

    `None` and `0` — different things: zero means "libtest said there are no tests", and
    `None` — "this is not a libtest output", and the second case must be visible in the report.
    """
    if not any(LISTED_TEST.search(line) for line in text.splitlines()):
        return None
    return sum(1 for line in text.splitlines() if LISTED_TEST.search(line))


def execute(argv: list[str], cwd: Path, timeout: float) -> dict:
    """Run argv in the directory and return everything known about the run.

    On timeout, the entire process group is terminated, and the accumulated output is saved:
    terminating only the direct child leaves the cargo children to work and write to
    the same directory.
    """
    started = time.monotonic()
    proc = subprocess.Popen(
        argv,
        cwd=cwd,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        start_new_session=True,
    )
    timed_out = False
    try:
        out, err = proc.communicate(timeout=timeout)
    except subprocess.TimeoutExpired:
        timed_out = True
        try:
            os.killpg(os.getpgid(proc.pid), signal.SIGKILL)
        except ProcessLookupError:
            pass
        out, err = proc.communicate()

    return {
        "argv": list(argv),
        "exit_code": None if timed_out else proc.returncode,
        "timed_out": timed_out,
        "duration_s": round(time.monotonic() - started, 3),
        "stdout": out.decode("utf-8", "replace"),
        "stderr": err.decode("utf-8", "replace"),
    }

# Flags where the command lists tests but does not execute them. Their run cannot
# issue certificate for completed tests: `passed > 0` there is no such thing here, it's a greedy string parser
# once it would have issued '71 tests completed' where 71 tests were even not run.
ENUMERATE_FLAGS = ("--list", "--no-run")

# The sign that the team did nothing but listed them.
DISCOVERY_ONLY = "DISCOVERY_ONLY"


def enumerates_only(argv: list[str]) -> bool:
    """Does the command list tests instead of executing them."""
    head = argv[: argv.index("--")] if "--" in argv else argv
    return any(token in ENUMERATE_FLAGS for token in head)


def run_command(
    command: str,
    packages: dict[str, set[str]],
    sandbox: Path,
    timeout: float,
    discover: bool = True,
) -> dict:
    """Run one command and return a receipt for the report.

    None of the quantities are derived from another: `selected_by_list` — is what
    the command was supposed to execute, and `totals` — is what it actually executed.
    They cannot be mixed, otherwise "found 71" becomes "71 executed."
    """
    from packet_replay_aggregate import classify, parse_result_lines
    from packet_replay_validate import VALID_COMMAND, classify_command

    record: dict[str, object] = {
        "command": command,
        "argv": [],
        "status": "",
        "package": "",
        "target": "",
        "filter": "",
        "selected_by_list": None,
        "totals": None,
        "exit_code": None,
        "timed_out": False,
        "duration_s": 0.0,
        "verdict": "",
        "reason": "",
        "execution_kind": "",
    }

    meaning = classify_command(command, packages)
    record["status"] = meaning["status"]
    record["package"] = meaning["package"]
    record["target"] = meaning["target"]
    record["filter"] = meaning["filter"]

    if meaning["status"] != VALID_COMMAND:
        record["verdict"] = meaning["status"]
        record["reason"] = meaning["reason"]
        return record

    argv, refusal = build_run_argv(command)
    record["argv"] = argv
    if refusal:
        record["verdict"] = UNSUPPORTED
        record["reason"] = refusal
        return record

    # Enumerating command and is discovery: separate run is not needed, second
    # run of the same line would count it the same twice.
    enumerates = enumerates_only(argv)
    record["execution_kind"] = DISCOVERY_ONLY if enumerates else "RUN"
    if discover and not enumerates:
        listed = execute(discovery_argv(argv), sandbox, timeout)
        record["selected_by_list"] = count_listed(listed["stdout"])

    run = execute(argv, sandbox, timeout)
    totals = parse_result_lines(run["stdout"])
    record["totals"] = totals
    record["exit_code"] = run["exit_code"]
    record["timed_out"] = run["timed_out"]
    record["duration_s"] = run["duration_s"]

    if enumerates and record["selected_by_list"] is None:
        record["selected_by_list"] = count_listed(run["stdout"])

    selected = record["selected_by_list"]
    record["verdict"] = classify(totals, run["exit_code"] or 0, run["timed_out"], selected)
    if record["verdict"] == "PASS" and enumerates:
        record["verdict"] = INCONCLUSIVE_NO_RESULT
        record["reason"] = "Command enumerated tests, but did not execute them"
    return record
