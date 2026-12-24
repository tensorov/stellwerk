#!/usr/bin/env bash
# -*- mode: sh; sh-shell: bash -*-
#
# General library for scripts/ablation.
# Dependencies: bash, coreutils, tar, jq (jq - only for gen-configs.sh).
# Constants for old measurements and metric logic - in derive.sh, here only general utilities.

set -euo pipefail

# Catalog with the most scripts (for calling gen-configs.sh and reading variants/).
ABL_SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"

# Portability (used in QA run in sandbox; not set in battle):
#   ABL_HOME_OVERRIDE — instead of $HOME (snapshots/variants out-of-repo configs)
#   ABL_REPO_OVERRIDE — instead of the repository path
if [ -n "${ABL_HOME_OVERRIDE:-}" ]; then
  ABL_HOME="$ABL_HOME_OVERRIDE"
else
  ABL_HOME="$HOME"
fi

# Repository root: scripts/ablation/_lib.sh -> ../..
if [ -n "${ABL_REPO_OVERRIDE:-}" ]; then
  REPO_ROOT="$ABL_REPO_OVERRIDE"
else
  REPO_ROOT="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd)"
fi
ABL_ROOT="$REPO_ROOT/.ablation"
SNAP_ROOT="$ABL_ROOT/snapshots"
RESULTS_ROOT="$ABL_ROOT/results"
VARIANTS_DIR="$ABL_ROOT/variants"
XDIR_ROOT="$ABL_ROOT/xdg"
LATEST_FILE="$SNAP_ROOT/LATEST"

log()  { printf '[ablation] %s\n' "$*" >&2; }
die()  { printf '[ablation] ERROR: %s\n' "$*" >&2; exit 1; }

# Tag sanitization: allowed [A-Za-z0-9._-], rest -> '_'
sanitize_tag() {
  printf '%s' "${1:?tag required}" | tr -c 'A-Za-z0-9._-' '_'
}

# UTC timestamp: YYYYmmddTHHMMSSZ
stamp() { date -u +%Y%m%dT%H%M%SZ; }

# Code absolute path into unique copy name (without '/')
# Example: /home/u/.omo/omo.jsonc -> home__u__.omo__omo.jsonc
encode_path() {
  local p="$1"
  p="${p%/}"
  printf '%s' "${p#/}" | sed 's#/#__#g'
}

# One-level tree copy (without chown/chgrp), with optional exclusion.
# arg: copy_dir SRC DST [EXCLUDE_GLOB]
copy_dir() {
  local src="$1" dst="$2" excl="${3:-}"
  mkdir -p -- "$dst"
  if [ -n "$excl" ]; then
    tar --exclude="$excl" -C "$src" -cf - . | tar -C "$dst" -xf -
  else
    tar -C "$src" -cf - . | tar -C "$dst" -xf -
  fi
}

# Sources for snapshots (P1 + PROBE). String: kind<tab>path[<tab>exclude]
# kind: file | dir. Third column for dir - glob exclusion when copying.
ablation_sources() {
  local home proj
  home="$ABL_HOME"
  proj="${PROJECT_DIR:-$REPO_ROOT}"
  printf 'file\t%s/.omo/omo.jsonc\n' "$home"                  # OMO-config (outside repo; *.bak.* DO NOT touch)
  printf 'file\t%s/.config/opencode/opencode.json\n' "$home"  # Global OpenCode (outside repo)
  printf 'file\t%s/opencode.json\n' "$proj"                   # Project OpenCode (plugin + polyforge)
  printf 'dir\t%s/.opencode\tnode_modules\n' "$proj"          # project catalog .opencode (node_modules not copied)
  if [ -f "$proj/.omo/omo.jsonc" ]; then
    printf 'dir\t%s/.omo\n' "$proj"                           # project .omo — only if omo.jsonc appears (P1)
  fi
  if [ -d "$home/.config/opencode/agents" ]; then
    printf 'dir\t%s/.config/opencode/agents\n' "$home"        # global markdown agents, if they appear
  fi
}

# Snapshot target resolution: catalog or name (ts_tag) -> absolute path under SNAP_ROOT.
resolve_snapshot() {
  local target="${1:-}"
  if [ -z "$target" ]; then
    [ -f "$LATEST_FILE" ] || die "LATEST is missing; specify the snapshot catalog"
    target="$(cat "$LATEST_FILE")"
  fi
  local snap
  case "$target" in
    /*) snap="$target" ;;
    *)  snap="$SNAP_ROOT/$target" ;;
  esac
  case "$snap" in
    "$SNAP_ROOT"/*) : ;;
    *) die "snapshot outside SNAP_ROOT: $snap" ;;
  esac
  printf '%s\n' "$snap"
}

# Wide header of V-table. Argument: full path to ledger.tsv on site.
table_header() {
  printf '# Ablation — V-table\n'
  printf '\n'
  printf 'Harness: opencode %s, OMO oh-my-openagent@4.19.4, polyforge-mcp v0.4.0.\n' "$(opencode --version 2>/dev/null || echo '?')"
  printf 'All measurements: prompt "." on ONE model (recorded in each line), counter input provider.\n'
  printf 'V-variants default on big-pickle (256k); qwen-lines are explicitly marked by the model.\n'
  printf 'Logic: V0/V1 = repeat A/B (translation factor); V2 = ordinary OMO stack (OMO + current MCP surface),\n'
  printf '  closer to old D/E, NOT to C. Diets: V4 agents, V5 mcp, V5h hooks(56), V5x commands(6).\n'
  printf 'Solutions — by V6/V7_qwen_est and residual_core, see derive.sh.\n'
  printf '\n## Measured\n'
  printf '| VAR | Tokens | Model | Note | TS |\n'
  printf '|---|---:|---|---|---|\n'
}

# All table rows from ledger (without logger header).
table_rows() {
  local ledger="$1"
  tail -n +2 "$ledger" | while IFS=$'\t' read -r var tok model note ts; do
    printf '| %s | %s | %s | %s | %s |\n' \
      "${var:-?}" "${tok:-?}" "${model:-?}" "${note:--}" "${ts:-?}"
  done
}

# Current content of the Derived section between markers (empty if no markers are present).
derived_inner_current() {
  local md="$1"
  if [ -f "$md" ]; then
    sed -n '/^<!-- DERIVED:BEGIN -->$/,/^<!-- DERIVED:END -->$/p' "$md" \
      | sed '1d;$d'
  fi
}

# Assembly of TABLE.md: header + rows from ledger + Derived section with given internality.
# args: LEDGER MD DERIVED_INNER
render_table() {
  local ledger="$1" md="$2" inner="$3"
  {
    table_header "$ledger"
    table_rows "$ledger"
    printf '\n## Derived\n'
    printf '<!-- DERIVED:BEGIN -->\n'
    [ -z "$inner" ] || printf '%s\n' "$inner"
    printf '<!-- DERIVED:END -->\n'
  } > "$md.tmp"
  mv -- "$md.tmp" "$md"
}

# ---------------------------------------------------------------------------
# Helpers for apply-<VAR>.sh
# ---------------------------------------------------------------------------

# Relay paths of project configurations that are renamed temporarily
# no-OMO variants (V0/V1/V9). OMO variants (V2/V4/V5/V5h/V5x/V6/V7) require,
# to be in place.
PROJECT_PREPEND_ITEMS=("opencode.json" ".opencode")

# ensure_renamed SUFFIX — hide «real» project configs under
# *.ablation_bak_<SUFFIX>. If the file is already renamed with another suffix —
# rename it to new (scenario V0 -> V1 -> V9).
ensure_renamed() {
  local suffix="$1" rel base m bak
  for rel in "${PROJECT_PREPEND_ITEMS[@]}"; do
    base="$REPO_ROOT/$rel"
    if [ -e "$base" ]; then
      mv -- "$base" "$base.ablation_bak_$suffix"
      log "renamed: $base -> $base.ablation_bak_$suffix"
      continue
    fi
    shopt -s nullglob
    m=("$base".ablation_bak_*)
    shopt -u nullglob
    case "${#m[@]}" in
      0)
        [ -e "$base.ablation_bak_$suffix" ] \
          || die "no live $base and no bak for $suffix"
        ;;
      1)
        bak="${m[0]}"
        if [ "$bak" != "$base.ablation_bak_$suffix" ]; then
          mv -- "$bak" "$base.ablation_bak_$suffix"
          log "chained: $bak -> $base.ablation_bak_$suffix"
        fi
        ;;
      *)
        die "ambiguous bak for $base: ${m[*]}"
        ;;
    esac
  done
}

# ensure_live_omo — return project configs to place (for OMO variants):
# any *.ablation_bak_* -> live. Fails if both states are mixed up.
ensure_live_omo() {
  local rel base m
  for rel in "${PROJECT_PREPEND_ITEMS[@]}"; do
    base="$REPO_ROOT/$rel"
    shopt -s nullglob
    m=("$base".ablation_bak_*)
    shopt -u nullglob
    if [ -e "$base" ]; then
      [ "${#m[@]}" -eq 0 ] || die "live $base And bak at the same time: ${m[*]}"
      continue
    fi
    if [ "${#m[@]}" -eq 1 ]; then
      mv -- "${m[0]}" "$base"
      log "un-renamed: ${m[0]} -> $base"
    else
      die "no live $base and no bak — OMO variant needs live config: ${m[*]:-}"
    fi
  done
}

# install_global_omo — regenerate and install the unified MCP variant
# global config (P3: polyforge on, grep_app off, lsp off).
install_global_omo() {
  "$ABL_SCRIPT_DIR/gen-configs.sh"
  cp -- "$VARIANTS_DIR/global_opencode_omo.json" "$ABL_HOME/.config/opencode/opencode.json"
  log "global OpenCode -> OMO-MCP variant (P3): $ABL_HOME/.config/opencode/opencode.json"
}

# install_omo_config FILE — whole-file replacement of ~/.omo/omo.jsonc.
install_omo_config() {
  local f="$1"
  [ -f "$f" ] || die "no OMO variant: $f"
  cp -- "$f" "$ABL_HOME/.omo/omo.jsonc"
  log "OMO configuration: $ABL_HOME/.omo/omo.jsonc <- $f"
}

# print_guide AGENT VAR NOTE — final instruction for User
# (assistant opencode does NOT run; measures only User)
print_guide() {
  local agent="$1" var="$2" note="${3:--}"
  cat <<EOF

== NEXT (done by the User; opencode assistant is not started) ==
  opencode ~/gits/stellwerk
  (make sure: status line model = big-pickle; active agent = $agent)
  send exactly one character: .
  copy the input token count and run:
  ./scripts/ablation/record.sh $var <tokens> big-pickle "$note"
EOF
}

# ---------------------------------------------------------------------------
# Phase 3.5 — automation run (opencode run --format json)
# ---------------------------------------------------------------------------

# Interpreter for extract-tokens.py and metrics, binary opencode. Overridable
# for QA (fixed opencode) without changing the called code.
PYTHON3="${PYTHON3:-python3}"
OPENCODE_BIN="${OPENCODE_BIN:-opencode}"

# ~/.ablation/current-run.env — which variant is currently applied + agent + XDG
CURRENT_RUN_ENV="$ABL_ROOT/current-run.env"

# emit_current_run_env VAR AGENT NOTE [XDG] — write current-run.env.
# Values are written through printf %q (shell-safe). There are no secrets here by construction:
# XDG-path is purely internal, note — literal description of the variant.
emit_current_run_env() {
  local var="$1" agent="$2" note="$3" xdg="${4:-}"
  [ -n "$var" ] || die "emit_current_run_env: VAR is empty"
  mkdir -p -- "$ABL_ROOT"
  {
    printf 'ABLATION_VAR=%s\n' "$(printf '%q' "$var")"
    printf 'ABLATION_AGENT=%s\n' "$(printf '%q' "$agent")"
    printf 'ABLATION_NOTE=%s\n' "$(printf '%q' "$note")"
    printf 'ABLATION_XDG_CONFIG_HOME=%s\n' "$(printf '%q' "$xdg")"
  } > "$CURRENT_RUN_ENV"
  chmod 600 -- "$CURRENT_RUN_ENV"
  log "current-run.env: VAR=$var AGENT=$agent XDG='$xdg'"
}

# read_current_run_env — fills CUR_VAR/CUR_AGENT/CUR_NOTE/CUR_XDG.
read_current_run_env() {
  CUR_VAR=""; CUR_AGENT=""; CUR_NOTE=""; CUR_XDG=""
  if [ -f "$CURRENT_RUN_ENV" ]; then
    local abvar abagent abnote abxdg
    abvar=""; abagent=""; abnote=""; abxdg=""
    source "$CURRENT_RUN_ENV"
    CUR_VAR="${ABLATION_VAR:-}"
    CUR_AGENT="${ABLATION_AGENT:-}"
    CUR_NOTE="${ABLATION_NOTE:-}"
    CUR_XDG="${ABLATION_XDG_CONFIG_HOME:-}"
  fi
}

# median_of NUM... — median (sort-driven).
median_of() {
  local sorted n mid v i=0
  sorted="$(printf '%s\n' "$@" | sort -n)"
  n="$(printf '%s\n' "$sorted" | sed '/^$/d' | wc -l)"
  [ "$n" -gt 0 ] || { echo 0; return 1; }
  mid=$(((n + 1) / 2))
  while IFS= read -r v; do
    [ -n "$v" ] || continue
    i=$((i + 1))
    if [ "$i" -eq "$mid" ]; then printf '%s\n' "$v"; return 0; fi
  done <<<"$sorted"
  return 1
}

# spread_pct NUM... — (max-min)/median*100, prints number or 0.
spread_pct() {
  local med lo hi
  med="$(median_of "$@" 2>/dev/null)" || med=0
  [ "$med" != "${med%%.*}" ] || [ -n "$med" ] || med=0
  lo="$(printf '%s\n' "$@" | sort -n | sed '/^$/d' | head -1)"
  hi="$(printf '%s\n' "$@" | sort -n | sed '/^$/d' | tail -1)"
  [ -n "$lo" ] && [ -n "$hi" ] || { echo 0; return 0; }
  awk -v lo="$lo" -v hi="$hi" -v med="$med" \
    'BEGIN { if (med > 0) printf "%.4f", (hi - lo) / med * 100; else printf "0" }'
}

# stability_for N SPREAD — STABLE | UNSTABLE | INSUFFICIENT (threshold 2%).
stability_for() {
  local n="$1" sp="$2"
  [ "$n" -ge 3 ] || { echo INSUFFICIENT; return 0; }
  awk -v sp="$sp" 'BEGIN { if (sp > 2.0) print "UNSTABLE"; else print "STABLE" }'
}