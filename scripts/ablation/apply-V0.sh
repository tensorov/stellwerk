#!/usr/bin/env bash
# -*- mode: sh; sh-shell: bash -*-
#
# apply-V0.sh — clean OpenCode without OMO and without MCP (repetition of old A).
# Project opencode.json and .opencode are hidden under *.ablation_bak_V0,
# Global config is taken from .ablation/xdg/V0/opencode/opencode.json (XDG_CONFIG_HOME).
# Model: big-pickle (taken from live global config), provider counter.

set -euo pipefail
SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=./_lib.sh
source "$SCRIPT_DIR/_lib.sh"

VAR=V0
XDG_NAME="V0"
XDG_CONFIG_FILE="$XDIR_ROOT/$XDG_NAME/opencode/opencode.json"

snap="$("$SCRIPT_DIR/snapshot.sh" "pre-$VAR")"
log "snapshot before $VAR: $snap"

"$ABL_SCRIPT_DIR/gen-configs.sh"
ensure_renamed "$VAR"
mkdir -p "$XDIR_ROOT/$XDG_NAME/opencode"
cp -- "$VARIANTS_DIR/xdg-clean.json" "$XDG_CONFIG_FILE"
log "XDG-config: $XDG_CONFIG_FILE"

emit_current_run_env "$VAR" "build" "clean runtime, without OMO and without MCP (repeat A_qwen=8602)" "$XDIR_ROOT/$XDG_NAME"

cat <<EOF

== NEXT (User; opencode assistant is not started) ==
XDG_CONFIG_HOME="$REPO_ROOT/.ablation/xdg/$XDG_NAME" opencode ~/gits/stellwerk
  (global config = .ablation/xdg/$XDG_NAME/opencode/opencode.json: no mcp/lsp/plugin;
   project configs are hidden -> OMO and MCP are not loaded)
  Arrow/Tab -> agent: build
  Check: model = big-pickle.
  Send exactly one character: .
Copy the input token count and record:
./scripts/ablation/record.sh $VAR <tokens> big-pickle "clean runtime, without OMO and without MCP (repeat A_qwen=8602)"
EOF