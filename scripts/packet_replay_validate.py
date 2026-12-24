"""Command semantics `cargo test`: positional filter against the name of target.

Key distinction for which the module is separated: in
`cargo test -p stellwerk-registry measure` word `measure` — positional TESTNAME-filter,
and NOT the name of the binary and not target. Cargo selects tests by name, and if none are found,
does nothing, but exits with code 0. Therefore, such a command is green and at the same time
checks nothing.

The existence of package and target is checked through `cargo metadata`: filename from the line
command output cannot be displayed, exactly this technique led to a false discovery about non-existent tests.

Nothing is executed: only the decision on whether to run and what exactly it will choose.
"""

from __future__ import annotations

import fnmatch
import json
import re
import shlex
import subprocess
from pathlib import Path

WORKSPACE = Path(__file__).resolve().parent.parent


# Parameters that allow exiting the sandbox or replacing the executable configuration
# Cargo. The entire purpose is rejected: their presence makes the command's result unsuitable
# for checking exactly this workspace.


FORBIDDEN_FLAGS = (
    "--manifest-path",
    "--config",
    "--target-dir",
    "--lockfile-path",
    "-Z",
)

# The first two elements of the command: program and subcommand. Beyond that - only the known.
CARGO_TEST_HEAD = ("cargo", "test")

# Shell operators. Their presence indicates that before us is not one command, but
# pipeline, and running through such an shell text would execute, which is prohibited.
SHELL_OPERATORS = ("|", "||", "&&", ";", ">", "<", "$(", "`", "&", "\n", "\r")

VALID_COMMAND = "VALID_COMMAND"
INVALID_PACKAGE = "INVALID_PACKAGE"
INVALID_TARGET = "INVALID_TARGET"
UNSUPPORTED_COMMAND = "UNSUPPORTED_COMMAND"
PARSE_ERROR = "PARSE_ERROR"

# Values taken as target. Positional word here DOES NOT include: this is a filter.
TARGET_FLAGS = ("--test", "--bin")


def load_metadata() -> dict:
    """Read `cargo metadata` once per run.

    The only source of truth about which package and target exist: the filename
    from the command line or the name of the package output cannot be used, exactly this
    approach led to a false discovery about missing tests M1.

    The root is taken from the location of the script itself, not from the calling argument:
    the path to the workspace should not be set externally, otherwise the check can be redirected
    to another project and obtain a true response about what was asked.
    """
    out = subprocess.run(
        ["cargo", "metadata", "--no-deps", "--format-version", "1"],
        cwd=WORKSPACE,
        capture_output=True,
        text=True,
        check=False,
    )
    if out.returncode != 0:
        return {}
    try:
        return json.loads(out.stdout)
    except json.JSONDecodeError:
        return {}


def metadata_index(meta: dict) -> tuple[dict[str, set[str]], dict[str, set[str]]]:
    """Build indexes: package → targets, package → targets across all metadata."""
    packages: dict[str, set[str]] = {}
    targets: dict[str, set[str]] = {}
    for pkg in meta.get("packages", []):
        name = pkg.get("name")
        if not name:
            continue
        names: set[str] = set()
        for target in pkg.get("targets", []):
            kinds = target.get("kind") or []
            for kind in kinds:
                names.add(f"{kind}:{target.get('name')}")
            names.add(str(target.get("name")))
        packages[name] = names
        targets[name] = names
    return packages, targets


def classify_command(command: str, packages: dict[str, set[str]]) -> dict:
    """Disassemble the family command `cargo test` and say that it means.

    Returns a dictionary with status, packet, task, and positional filter. It does nothing:
    this is the decision on whether the command can even be run and what exactly
    it will choose.
    """
    verdict: dict[str, object] = {
        "status": UNSUPPORTED_COMMAND,
        "package": "",
        "target": "",
        "filter": "",
        "reason": "",
    }

    if any(op in command for op in SHELL_OPERATORS):
        verdict["reason"] = "shell operator or line break in the command"
        return verdict
    if not packages:
        verdict["reason"] = "Could not read cargo metadata"
        return verdict

    try:
        argv = shlex.split(command)
    except ValueError as exc:
        verdict["status"] = PARSE_ERROR
        verdict["reason"] = f"arguments could not be parsed: {exc}"
        return verdict

    if len(argv) < 2 or tuple(argv[:2]) != CARGO_TEST_HEAD:
        verdict["reason"] = "not a cargo test family"
        return verdict

    package = ""
    target = ""
    positional: list[str] = []
    index = 2
    after_sep = False
    saw_sep = False

    while index < len(argv):
        token = argv[index]
        if token == "--":
            saw_sep = True
            after_sep = True
            index += 1
            continue
        if not after_sep:
            if token in FORBIDDEN_FLAGS:
                verdict["reason"] = f"flag {token} changes configuration or the sandbox"
                return verdict
            if token in ("-p", "--package"):
                index += 1
                package = argv[index] if index < len(argv) else ""
                index += 1
                continue
            if token.startswith("--package="):
                package = token.split("=", 1)[1]
                index += 1
                continue
            if token in TARGET_FLAGS:
                index += 1
                target = argv[index] if index < len(argv) else ""
                index += 1
                continue
            if token.startswith("--test=") or token.startswith("--bin="):
                target = token.split("=", 1)[1]
                index += 1
                continue
            if token.startswith("-"):
                index += 1
                continue
            positional.append(token)
            index += 1
            continue
        index += 1

    if package and package not in packages:
        verdict["status"] = INVALID_PACKAGE
        verdict["reason"] = f"package {package} is not in cargo metadata"
        return verdict

    if target:
        known = packages.get(package, set())
        if target in known:
            verdict["status"] = VALID_COMMAND
            verdict["package"] = package
            verdict["target"] = target
            return verdict
        if any(ch in target for ch in "*?["):
            # Target specified by example: an exact name is not required, but ambiguous
            # Examples cannot be guessed — this is a refusal, not 'might fit'.
            verdict["reason"] = "The target example is ambiguous for checking"
            return verdict
        verdict["status"] = INVALID_TARGET
        verdict["reason"] = f"target {target} is not in package {package}"
        return verdict

    verdict["status"] = VALID_COMMAND
    verdict["package"] = package
    verdict["target"] = ""
    verdict["filter"] = " ".join(positional)
    return verdict


def validate(rows: list[dict[str, str]]) -> int:
    """Print the semantics of each command. Nothing is executed.

    Lines are passed to the entry point: file plan traversal — not the validator's concern, and
    trying to do it here would mean either cyclic import or copy-paste
    parsing in two places.
    """
    packages, _ = metadata_index(load_metadata())
    # The number of read packets is printed always: empty index on successful run
    # and a zero index for unread metadata would look the same, but mean
    # other — first about the command format, second about broken environment.
    print(f"METADATA_PACKAGES={len(packages)}")
    for row in rows:
        verdict = classify_command(row["command"], packages)
        print(
            f"{verdict['status']}\t{row['milestone']}/{row['packet_id']}"
            f"\tPACKAGE={verdict['package'] or '-'}"
            f"\tTARGET={verdict['target'] or '-'}"
            f"\tFILTER={verdict['filter'] or '-'}"
            f"\t{verdict['reason'] or row['command']}"
        )
    return 0
