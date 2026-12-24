""" Sandbox run: copy of the repository tree through `git archive HEAD`.

A separate module because it is a different subject than parsing commands and arithmetic
of the result lines. There are no printed reports or classification — only
extracting the state of the repository into a directory, safe for execution.

Why is this needed: an acceptance command run does not have the right to modify the working tree.
`git archive` exports only tracked files, so the sandbox contains no
`.git`, no possibility to add to history. Copy `cp -r` this is not suitable:
it drags behind `.git` completely.

Rules that the module is obligated to comply with:

* No command is executed by the shell string — only the list of arguments;
* sandbox lives outside the working tree, otherwise a run will corrupt the sources;
* catalog of the sandbox is printed machine-readable, not parsed from prose
  output: the path should be consumed without computation on the calling side.
"""

from __future__ import annotations

import shutil
import subprocess
import tempfile
from pathlib import Path

WORKSPACE = Path(__file__).resolve().parent.parent

SANDBOX_PREFIX = "stellwerk-replay-"


def _run(argv: list[str], repo: Path, stdin: bytes | None = None) -> bytes:
    """Execute one external command and return its stdout.

    `shell` not used: the list of arguments is passed as is. This is not
    paranoia — exactly this prohibition closes the gap where a command line from a packet-file
    could have turned into an arbitrary shell.
    """
    done = subprocess.run(
        argv,
        cwd=repo,
        input=stdin,
        capture_output=True,
        check=False,
    )
    if done.returncode != 0:
        detail = done.stderr.decode("utf-8", "replace").strip()
        raise RuntimeError(f"{argv[0]} did not run: {detail or 'No output'}")
    return done.stdout


def make_sandbox(repo: Path | None = None) -> Path:
    """Create a directory and unpack into it `git archive HEAD`.

    Returns the path that still exists: cleaning — a task that is demanding, because
    what only the one who initiates knows when the check is finished.
    """
    source = repo or WORKSPACE
    archive = _run(["git", "archive", "--format=tar", "HEAD"], source)
    target = Path(tempfile.mkdtemp(prefix=SANDBOX_PREFIX))
    try:
        _run(["tar", "--extract", "--file", "-", "--directory", str(target)], source, archive)
    except RuntimeError:
        # A directory without an unpacked tree is useless and only takes up space:
        # Leaving it means leaving something on disk that no one will delete.
        shutil.rmtree(target, ignore_errors=True)
        raise
    return target


def sandbox_report(sandbox: Path) -> str:
    """The line by which the caller learns the path of the sandbox."""
    return f"SANDBOX={sandbox}"