#!/usr/bin/env bash
# -*- mode: sh; sh-shell: bash -*-
#
# apply-V7.sh — QUESTION: can a thin standard Planner be made inside OMO?
#   OMO ENABLED (diet = V5x) + agents.sisyphus.prompt = micro-prompt (omo_v7.jsonc).
#   Active agent: sisyphus (Tab -> sisyphus; default_agent from V6 is not required).
#   Custom agent stellwerk-micro from V6 and default_agent are removed,
#   the current project opencode.json is restored from the V6 project backup.

set -euo pipefail
SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=./_lib.sh
source "$SCRIPT_DIR/_lib.sh"

VAR=V7
AGENT_MD="$REPO_ROOT/.opencode/agents/stellwerk-micro.md"
PROJ_CFG="$REPO_ROOT/opencode.json"
REAL_CFG="$VARIANTS_DIR/project_opencode_real.json"

snap="$("$SCRIPT_DIR/snapshot.sh" "pre-$VAR")"
log "snapshot before $VAR: $snap"

ensure_live_omo

# return the current project config (remove default_agent from V6)
if [ -f "$REAL_CFG" ]; then
  cp -- "$REAL_CFG" "$PROJ_CFG"
  log "project opencode.json -> native (default_agent=stellwerk-micro removed)"
else
  die "no backup of the current project config: $REAL_CFG (was apply-V6 not run?)"
fi

# remove custom agent V6 (if remains)
[ -f "$AGENT_MD" ] && { rm -f -- "$AGENT_MD"; log "agent V6 removed: $AGENT_MD"; }

install_global_omo
install_omo_config "$ABL_SCRIPT_DIR/variants/omo_v7.jsonc"

emit_current_run_env "$VAR" "sisyphus" \
  "diet V5x + agents.sisyphus.prompt = micro; sisyphus is active"

print_guide "sisyphus (thin through override prompt)" "$VAR" \
  "diet V5x + agents.sisyphus.prompt = micro; sisyphus active; Tab -> sisyphus"