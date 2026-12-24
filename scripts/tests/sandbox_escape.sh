#!/usr/bin/env bash
# P4.7: negative sandbox-escape suite over every P4.4 refusal class.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$REPO_ROOT"

fail() {
    printf 'sandbox-escape: FAIL: %s\n' "$*" >&2
    exit 1
}

pass() {
    printf 'ok - sandbox escape refused: %s\n' "$*"
}

TMP="$(mktemp -d "${TMPDIR:-/tmp}/stellwerk-sandbox-escape.XXXXXX")"
trap 'rm -rf "$TMP"' EXIT HUP INT TERM
LOG="$TMP/sandbox_bwrap.log"

if ! cargo test --locked -p stellwerk-task --test sandbox_bwrap -- --test-threads=1 \
    >"$LOG" 2>&1; then
    cat "$LOG" >&2
    fail "sandbox_bwrap negative suite failed"
fi

require_refusal() {
    label="$1"
    test_name="$2"
    grep -Fq "test $test_name ... ok" "$LOG" \
        || fail "$label: required refusal case did not pass: $test_name"
    pass "$label"
}

require_refusal "symlink escape to outside workspace" \
    a_symlink_escape_is_refused_before_launch
require_refusal "double symlink chain to outside workspace" \
    a_symlink_escape_is_refused_before_launch
require_refusal "hardlink to outside workspace" \
    a_hardlink_to_an_outside_file_is_refused
require_refusal "/proc/self/fd and proc links" \
    a_proc_self_link_is_refused
require_refusal "dot-dot traversal and traversal past root" \
    a_write_path_that_escapes_after_dot_dot_is_refused_before_the_process_starts
require_refusal "write to a path through a symlink outside workspace" \
    a_missing_path_under_a_symlinked_directory_cannot_escape
require_refusal "symlinked sandbox root" \
    a_symlinked_work_root_is_refused

printf 'ok - sandbox_escape: all P4.4 escape attempts refused before launch\n'
