#!/usr/bin/env bash
# -*- mode: sh; sh-shell: bash -*-
#
# apply-V9.sh — CLEAN runtime (without OMO) + stellwerk-micro + polyforge.
# Project configs are hidden under *.ablation_bak_V9 (inherits suffix from V0..V1).
# Global config from .ablation/xdg/V9/opencode/opencode.json:
#   xdg-polyforge + default_agent=stellwerk-micro;
#   agent .ablation/xdg/V9/opencode/agents/stellwerk-micro.md (global, XDG).
# Goal: clean runtime measures micro — this is the lower boundary.

set -euo pipefail
SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=./_lib.sh
source "$SCRIPT_DIR/_lib.sh"

VAR=V9
XDG_NAME="V9"
XDG_ROOT="$XDIR_ROOT/$XDG_NAME"
XDG_CONFIG_FILE="$XDG_ROOT/opencode/opencode.json"

snap="$("$SCRIPT_DIR/snapshot.sh" "pre-$VAR")"
log "snapshot before $VAR: $snap"

"$ABL_SCRIPT_DIR/gen-configs.sh"
ensure_renamed "$VAR"
mkdir -p "$XDG_ROOT/opencode/agents"

jq '.default_agent = "stellwerk-micro"' "$VARIANTS_DIR/xdg-polyforge.json" \
  > "$XDG_CONFIG_FILE.tmp"
chmod 600 -- "$XDG_CONFIG_FILE.tmp"
mv -- "$XDG_CONFIG_FILE.tmp" "$XDG_CONFIG_FILE"
log "XDG-config: $XDG_CONFIG_FILE (+ default_agent=stellwerk-micro)"

cp -- "$ABL_SCRIPT_DIR/variants/stellwerk-micro.md" "$XDG_ROOT/opencode/agents/stellwerk-micro.md"
log "agent: $XDG_ROOT/opencode/agents/stellwerk-micro.md"

emit_current_run_env "$VAR" "stellwerk-micro" "clean runtime + polyforge + stellwerk-micro (without OMO)" "$XDG_ROOT"

cat <<EOF

== NEXT (User; opencode assistant is not started) ==
XDG_CONFIG_HOME="$REPO_ROOT/.ablation/xdg/$XDG_NAME" opencode ~/gits/stellwerk
  (global config = .ablation/xdg/$XDG_NAME/opencode/opencode.json: only polyforge MCP +
   agent stellwerk-micro; project configs are hidden -> OMO is not loaded)
  Check: status line agent = stellwerk-micro (default_agent), model = big-pickle.
  If the agent is not the default: Arrow/Tab -> agent: stellwerk-micro.
  Send exactly one character: .
Copy the input token count and record:
./scripts/ablation/record.sh $VAR <tokens> big-pickle "clean runtime + polyforge + stellwerk-micro (without OMO)"
EOF