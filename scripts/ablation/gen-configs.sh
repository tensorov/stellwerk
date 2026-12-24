#!/usr/bin/env bash
# -*- mode: sh; sh-shell: bash -*-
#
# gen-configs.sh — generates whole-file config variants from LIVING
# ~/.config/opencode/opencode.json (read-only source). Results:
#   .ablation/variants/global_opencode_omo.json  — OMO-variants (P3):
#         mcp.polyforge enabled:true, mcp.grep_app enabled:false, mcp.lsp enabled:false;
#         provider/model/small_model/disabled_providers and others — as in live config.
#   .ablation/variants/xdg-clean.json            — XDG V0: without mcp, lsp, plugin (P2).
#   .ablation/variants/xdg-polyforge.json        — XDG V1/V9: mcp.polyforge enabled:true (P2).
#
# API keys in .ablation/variants/ (gitignored). Content in command line/logs
# is never printed — only the path and sha256.

set -euo pipefail
SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=./_lib.sh
source "$SCRIPT_DIR/_lib.sh"

command -v jq >/dev/null 2>&1 || die "jq not found (needed for JSON-safe transformation; already installed in the system)"

src="$ABL_HOME/.config/opencode/opencode.json"
[ -f "$src" ] || die "no live global config: $src"

mkdir -p -- "$VARIANTS_DIR"

tmp="$VARIANTS_DIR/.tmp.$$"

# OMO variant of global config (P3): unified MCP state.
jq '(.mcp // {} | .polyforge.enabled = true | .grep_app.enabled = false | .lsp.enabled = false) as $m | .mcp = $m' \
  "$src" > "$tmp"
chmod 600 -- "$tmp"
mv -- "$tmp" "$VARIANTS_DIR/global_opencode_omo.json"

# XDG V0: without mcp, lsp, plugin (P2). provider/model/small_model/disabled_providers remain.
jq 'del(.mcp, .lsp, .plugin)' "$src" > "$tmp"
chmod 600 -- "$tmp"
mv -- "$tmp" "$VARIANTS_DIR/xdg-clean.json"

# XDG V1/V9: only polyforge MCP, autoload (P2).
jq 'del(.lsp, .plugin) | .mcp = { polyforge: { type: "local", command: ["polyforge-mcp"], enabled: true } }' \
  "$src" > "$tmp"
chmod 600 -- "$tmp"
mv -- "$tmp" "$VARIANTS_DIR/xdg-polyforge.json"

log "generated (without output content):"
for f in global_opencode_omo.json xdg-clean.json xdg-polyforge.json; do
  log "  $VARIANTS_DIR/$f  sha256=$(sha256sum "$VARIANTS_DIR/$f" | awk '{print $1}')"
done