#!/usr/bin/env bash
# -*- mode: sh; sh-shell: bash -*-
#
# apply-V1.sh — clean OpenCode without OMO, only MCP polyforge.
# Repeat old B (A + polyforge MCP). Project configs are hidden under
# *.ablation_bak_V1 (inherits suffix if already renamed V0).
# Global config from .ablation/xdg/V1/opencode/opencode.json (XDG_CONFIG_HOME).

set -euo pipefail
SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=./_lib.sh
source "$SCRIPT_DIR/_lib.sh"

VAR=V1
XDG_NAME="V1"
XDG_CONFIG_FILE="$XDIR_ROOT/$XDG_NAME/opencode/opencode.json"

snap="$("$SCRIPT_DIR/snapshot.sh" "pre-$VAR")"
log "snapshot before $VAR: $snap"

"$ABL_SCRIPT_DIR/gen-configs.sh"
ensure_renamed "$VAR"
mkdir -p "$XDIR_ROOT/$XDG_NAME/opencode"
cp -- "$VARIANTS_DIR/xdg-polyforge.json" "$XDG_CONFIG_FILE"
log "XDG-config: $XDG_CONFIG_FILE"

emit_current_run_env "$VAR" "build" "clean runtime + polyforge (repeat B_qwen=9415)" "$XDIR_ROOT/$XDG_NAME"

cat <<EOF

== NEXT (User; opencode assistant is not started) ==
XDG_CONFIG_HOME="$REPO_ROOT/.ablation/xdg/$XDG_NAME" opencode ~/gits/stellwerk
  (global config = .ablation/xdg/$XDG_NAME/opencode/opencode.json: only polyforge MCP;
   project configs are hidden -> OMO is not loaded)
  Arrow/Tab -> agent: build
  Check: model = big-pickle.
  Send exactly one character: .
Copy the input token count and record:
./scripts/ablation/record.sh $VAR <tokens> big-pickle "clean runtime + polyforge (repeat B_qwen=9415)"
EOF