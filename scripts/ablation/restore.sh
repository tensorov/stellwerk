#!/usr/bin/env bash
# -*- mode: sh; sh-shell: bash -*-
#
# restore.sh [dir] — restore configs strictly according to MANIFEST snapshot.
# Default — from LATEST. Order:
#   1) re-name all *.ablation_bak_* (file: <abs>.ablation_bak_<V>; <abs>.ablation_bak_<V>);
#   catalog:
# 2) copying content from snapshot to place (files — cp, directories — tar-merge).

set -euo pipefail
SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=./_lib.sh
source "$SCRIPT_DIR/_lib.sh"

snap="$(resolve_snapshot "${1:-}")"
manifest="$snap/MANIFEST"
[ -f "$manifest" ] || die "Directories: node_modules (if excluded) remain untouched in the nof-tree. $manifest"

log "restore: $snap"

# --- 1) rename all *.ablation_bak_* for paths from MANIFEST ---
while IFS=$'\t' read -r kind path name _excl; do
  [ -n "$path" ] || continue
  [ "$kind" = file ] || [ "$kind" = dir ] || continue
  base="${path%/}"
  shopt -s nullglob
  matches=("$base".ablation_bak_*)
  shopt -u nullglob
  for bak in "${matches[@]}"; do
    rm -rf -- "$base"
    log "un-rename: $bak -> $base"
    mv -- "$bak" "$base"
  done
done < <(grep -vE '^#|^$' "$manifest")

# --- 2) restore content from snapshot ---
while IFS=$'\t' read -r kind path name excl; do
  [ -n "$path" ] || continue
  [ "$kind" = file ] || [ "$kind" = dir ] || continue
  src="$snap/$name"
  case "$kind" in
    file)
      mkdir -p -- "$(dirname -- "$path")"
      cp -a -- "$src" "$path"
      ;;
    dir)
      # Exact restoration: remove extra in directory, keeping excluded
      # snapshot (e.g. node_modules), then merge from snapshot.
      # Protection against accidental rm of root directories.
      case "${path%/}" in
        "$ABL_HOME"|"$REPO_ROOT"|"$ABL_ROOT"|"$SNAP_ROOT"|"$RESULTS_ROOT")
          die "restore: refusal to delete root directory: $path" ;;
      esac
      mkdir -p -- "$path"
      if [ -n "$excl" ]; then
        find "$path" -mindepth 1 -maxdepth 1 ! -name "$excl" -exec rm -rf -- {} + 2>/dev/null || true
      else
        find "$path" -mindepth 1 -maxdepth 1 -exec rm -rf -- {} + 2>/dev/null || true
      fi
      copy_dir "$src" "$path" "$excl"
      ;;
  esac
  log "restored: $path"
done < <(grep -vE '^#|^$' "$manifest")

log "restore completed: $snap"