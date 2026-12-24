#!/usr/bin/env bash
# -*- mode: sh; sh-shell: bash -*-
#
# apply-V6.sh — QUESTION: does OMO tax exist even for NON-OMO agent?
#   OMO ENABLED (diet = V5x), active agent = custom OpenCode primary
#   agent `stellwerk-micro` (.opencode/agents/stellwerk-micro.md),
#   default_agent = "stellwerk-micro" (in project opencode.json).
#   sisyphus prompt is not overridden (this is done by V7).
# The current project opencode.json is saved in .ablation/variants/project_opencode_real.json
# (applying V7 will return it to its place).

set -euo pipefail
SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=./_lib.sh
source "$SCRIPT_DIR/_lib.sh"

VAR=V6
AGENT_MD="$ABL_SCRIPT_DIR/variants/stellwerk-micro.md"
PROJ_CFG="$REPO_ROOT/opencode.json"

snap="$("$SCRIPT_DIR/snapshot.sh" "pre-$VAR")"
log "snapshot before $VAR: $snap"

ensure_live_omo
install_global_omo
install_omo_config "$ABL_SCRIPT_DIR/variants/omo_v5x.jsonc"

# 1) The current project config is on backup for V7
cp -- "$PROJ_CFG" "$VARIANTS_DIR/project_opencode_real.json"
chmod 600 -- "$VARIANTS_DIR/project_opencode_real.json"

# 2) V6-variant project opencode.json: + default_agent = stellwerk-micro
command -v jq >/dev/null 2>&1 || die "jq not found"
jq '.default_agent = "stellwerk-micro"' "$PROJ_CFG" > "$VARIANTS_DIR/project_opencode_v6.json.tmp"
chmod 600 -- "$VARIANTS_DIR/project_opencode_v6.json.tmp"
mv -- "$VARIANTS_DIR/project_opencode_v6.json.tmp" "$VARIANTS_DIR/project_opencode_v6.json"

# 3) apply V6-project config
cp -- "$VARIANTS_DIR/project_opencode_v6.json" "$PROJ_CFG"
log "project opencode.json -> V6 (+ default_agent=stellwerk-micro)"

# 4) custom agent
mkdir -p -- "$REPO_ROOT/.opencode/agents"
cp -- "$AGENT_MD" "$REPO_ROOT/.opencode/agents/stellwerk-micro.md"
log "agent: $REPO_ROOT/.opencode/agents/stellwerk-micro.md"

emit_current_run_env "$VAR" "stellwerk-micro" \
  "custom primary agent stellwerk-micro inside OMO (diet V5x); sisyphus prompt did not change"

cat <<EOF

== NEXT (User; opencode assistant is not started) ==
  opencode ~/gits/stellwerk
  Check 1: status line agent = stellwerk-micro (default_agent), model = big-pickle.
  Check 2: if the UI shows ONLY sisyphus instead of stellwerk-micro -> report it, still measure:
      ./scripts/ablation/record.sh $VAR <tokens> big-pickle "NOT_APPLICABLE OMO overrides custom default_agent"
  Check 3: if Tab -> the stellwerk-micro agent is not visible at all:
      ./scripts/ablation/record.sh $VAR <tokens> big-pickle "NOT_APPLICABLE OMO hides custom agent"
  If visible and active:
      send exactly one character: .
      ./scripts/ablation/record.sh $VAR <tokens> big-pickle "custom primary agent stellwerk-micro inside OMO (V5x diet)"
EOF