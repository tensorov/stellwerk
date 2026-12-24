#!/usr/bin/env bash
# -*- mode: sh; sh-shell: bash -*-
#
# apply-V5x.sh — V5h + disabled_commands FULL enum (goal, refactor, start-work,
# stop-continuation, remove-ai-slops, hyperplan).
# disabled_skills/disabled_tools — open arrays (without enum) -> NOT_APPLICABLE.

set -euo pipefail
SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=./_lib.sh
source "$SCRIPT_DIR/_lib.sh"

VAR=V5x

snap="$("$SCRIPT_DIR/snapshot.sh" "pre-$VAR")"
log "snapshot before $VAR: $snap"

ensure_live_omo
install_global_omo
install_omo_config "$ABL_SCRIPT_DIR/variants/omo_v5x.jsonc"

emit_current_run_env "$VAR" "sisyphus" \
  "full diet: agents + mcps + hooks(56) + commands(6); skills/tools NOT_APPLICABLE"

print_guide "sisyphus" "$VAR" "full diet: agents + mcps + hooks(56) + commands(6); skills/tools NOT_APPLICABLE"