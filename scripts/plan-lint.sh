#!/usr/bin/env bash
# plan-lint.sh — acceptance of packet before handing over to worker.
#
# Session #3: Implementation has been moved to scripts/plan-lint.py (stdlib, without
# dependencies). Reason — the previous version checked only .sisyphus/plans/
# top-level and did not know about the nested layout .sisyphus/plans/<M>/,
# where the 36 M1–M3 packages live. In fact, it silently passed everything that was important.
set -uo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

if [ "${1:-}" = "--self-test" ]; then
  exec python3 "$HERE/plan-lint.py" --self-test
fi
exec python3 "$HERE/plan-lint.py" "$@"
