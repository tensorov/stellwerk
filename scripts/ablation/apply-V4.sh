#!/usr/bin/env bash
# -*- mode: sh; sh-shell: bash -*-
#
# apply-V4.sh — OMO diet #1: disabled_agents max.
# All canonical agents except sisyphus, build, and plan are disabled.
# If the start fails due to build/plan, remove them from the omo_v4.jsonc list.
# and note that this is the result of the experiment, not a harness error.

set -euo pipefail
SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=./_lib.sh
source "$SCRIPT_DIR/_lib.sh"

VAR=V4

snap="$("$SCRIPT_DIR/snapshot.sh" "pre-$VAR")"
log "snapshot before $VAR: $snap"

ensure_live_omo
install_global_omo
install_omo_config "$ABL_SCRIPT_DIR/variants/omo_v4.jsonc"

emit_current_run_env "$VAR" "sisyphus" \
  "agents diet max (10 OMO + build + plan is turned off); sisyphus is active"

print_guide "sisyphus" "$VAR" "agents diet max (10 OMO + build + plan is turned off); sisyphus is active"