#!/usr/bin/env bash
# -*- mode: sh; sh-shell: bash -*-
#
# apply-V2.sh — ordinary OMO stack (as it is currently used):
# OMO plugin + current OpenCode MCP over (polyforge on, grep_app off, lsp off).
# Closer to the old D/E, NOT to C. ~/.omo/omo.jsonc does not change (full OMO).
# Project opencode.json/.opencode are returned to their place (if hidden from V0/V1).

set -euo pipefail
SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=./_lib.sh
source "$SCRIPT_DIR/_lib.sh"

VAR=V2

snap="$("$SCRIPT_DIR/snapshot.sh" "pre-$VAR")"
log "snapshot before $VAR: $snap"

ensure_live_omo
install_global_omo
log "~/.omo/omo.jsonc DO NOT touch — OMO as it is (carrier: standard variant)."

emit_current_run_env "$VAR" "sisyphus" \
  "ordinary OMO stack = OMO + current MCP over (≈ old D/E, not C); omo.jsonc has not changed"

print_guide "sisyphus (OMS default)" "$VAR" \
  "ordinary OMO stack = OMO + current MCP over (≈ old D/E, not C); omo.jsonc has not changed"