#!/usr/bin/env bash
# -*- mode: sh; sh-shell: bash -*-
#
# apply-V5h.sh — V5 + disabled_hooks FULL HookNameSchema (56 names,
# verified with bundle: enum == all runtime isHookEnabled). Disabling some hooks
# (codegraph-bootstrap and others) can change behavior on startup — this diet, expected.

set -euo pipefail
SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=./_lib.sh
source "$SCRIPT_DIR/_lib.sh"

VAR=V5h

snap="$("$SCRIPT_DIR/snapshot.sh" "pre-$VAR")"
log "snapshot before $VAR: $snap"

ensure_live_omo
install_global_omo
install_omo_config "$ABL_SCRIPT_DIR/variants/omo_v5h.jsonc"

emit_current_run_env "$VAR" "sisyphus" \
  "agents diet + all mcps + disabled_hooks = 56 (full HookNameSchema)"

print_guide "sisyphus" "$VAR" "agents diet + all mcps + disabled_hooks = 56 (full HookNameSchema)"