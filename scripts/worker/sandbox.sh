#!/usr/bin/env bash
# sandbox.sh — isolation of the packet: git archive in /tmp, no .git, no symlinks outside.
#
# ORIGIN: incident F1 ablation (2026-09-24). Worker on packet-07a left from
# worktree and wrote 12 edits by absolute paths in ~/gits/stellwerk, because
# worktree contained .git pointing to host repo. Here sandbox physically does
# not contain .git, and prompt-guard prohibits absolute paths of repos.
#
# Functions:
#   sandbox_create <repo> <ref> <tag>            → echoes sandbox path
#   sandbox_path_guard <sandbox> <prompt...>      → 0 ok, 4 BLOCKED
#   sandbox_integrity_snapshot <repo> <out>       → repo state snapshot
#   sandbox_integrity_check <repo> <snapshot>     → 0 ok, 5 BLOCKED (write outside sandbox)
#   sandbox_diff <base_copy> <sandbox> <out>      → numstat + unified diff
#   sandbox_build_patch <sandbox> <out.patch>     → git-applicable patch (before deletion of .base)
#   sandbox_postflight <sandbox>                  → cargo fmt + clippy; !=0 → export prohibited
#   sandbox_export <sandbox> <target_branch>      → EXPLICIT export after acceptance
set -uo pipefail

sandbox_create() {
  local repo="$1" ref="$2" tag="$3" root="${SANDBOX_ROOT:-/tmp/stellwerk-sandbox}"
  case "$tag" in
    ""|.|..|*[!A-Za-z0-9._-]*|*..*)
      echo "BLOCKED: unsafe sandbox tag: $tag" >&2
      return 2
      ;;
  esac
  local sb="$root/$tag"
  rm -rf "$sb" "$sb.base"
  mkdir -p "$sb" "$sb.base"
  git -C "$repo" archive "$ref" | tar -x -C "$sb" || return 1
  git -C "$repo" archive "$ref" | tar -x -C "$sb.base" || return 1
  if [ -e "$sb/.git" ]; then
    echo "BLOCKED: .git exists in sandbox" >&2
    return 4
  fi
  printf '%s' "$sb"
}

sandbox_path_guard() {
  local sandbox="$1"; shift
  local repo
  repo="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
  if [ -L "$sandbox" ]; then
    echo "BLOCKED: sandbox is a symlink" >&2
    return 4
  fi
  local bad
  bad="$(find "$sandbox" -type l 2>/dev/null | while read -r l; do
           t="$(readlink -f "$l" 2>/dev/null)"
           case "$t" in "$sandbox"/*) ;; *) printf '%s -> %s\n' "$l" "$t" ;; esac
         done)"
  if [ -n "$bad" ]; then
    echo "BLOCKED: links point outside the sandbox:" >&2
    echo "$bad" >&2
    return 4
  fi
  local src
  for src in "$@"; do
    if [ -f "$src" ] && grep -qE "$repo|/home/[a-z]+/" "$src" 2>/dev/null; then
      echo "BLOCKED: absolute path to repo is in the prompt ($(basename "$src"))" >&2
      return 4
    fi
  done
  return 0
}

sandbox_integrity_snapshot() {
  local repo="$1" out="$2"
  { echo "HEAD $(git -C "$repo" rev-parse HEAD)"
    echo "--- status ---"
    git -C "$repo" status --porcelain=v1
    echo "--- diff quiet ---"
    if git -C "$repo" diff --quiet; then echo clean; else echo DIRTY; fi
  } > "$out"
}

sandbox_integrity_check() {
  local repo="$1" snap="$2" cur="$2.current"
  sandbox_integrity_snapshot "$repo" "$cur"
  if diff -u "$snap" "$cur" > "$cur.diff" 2>&1; then
    return 0
  fi
  echo "BLOCKED: worker wrote outside the sandbox (HEAD/repo status changed):" >&2
  head -20 "$cur.diff" >&2
  return 5
}

sandbox_diff() {
  local base="$1" sb="$2" out="$3"
  ( cd "$base" && find . -type f -not -path '*/target/*' -not -path '*/.git/*' -not -path './.night/runs/*' -not -path '*/node_modules/*' | sort ) > "$out.files.base"
  ( cd "$sb"   && find . -type f -not -path '*/target/*' -not -path '*/.git/*' -not -path './.night/runs/*' -not -path '*/node_modules/*' | sort ) > "$out.files.new"
  diff -ruN "$base" "$sb" > "$out.diff" 2>/dev/null
  local ins dele
  ins=$(grep -c '^+[^+]' "$out.diff" 2>/dev/null || echo 0)
  dele=$(grep -c '^-[^-]' "$out.diff" 2>/dev/null || echo 0)
  printf 'files_changed=%s insertions=%s deletions=%s\n' \
    "$(diff "$out.files.base" "$out.files.new" | grep -c '^>' || echo 0)" "$ins" "$dele" \
    > "$out.numstat"
  cat "$out.numstat"
}

# sandbox_build_patch — build a patch applicable through `git apply`.
#
# Origin (FINDING-02, session #2): sandbox_export reserialized the patch from
# `$sb.base`, but dispatch deleted `.base` at the end of the run (`rm -rf "$SB.base"`),
# and export always reported «no changes». Now the patch is assembled IN TIME
# run, while `.base` alive, and lies next to the log.
sandbox_build_patch() {
  local sb="$1" out="$2"
  mkdir -p "$(dirname "$out")"
  : > "$out"
  # Manifest: sha256 of each affected file AT THE TIME of patch build.
  # At the time of .base export, it has already been deleted and the patch cannot be rebuilt again, therefore
  # Without manifest, hope for operation order instead of proof.
  : > "$out.manifest"
  [ -d "$sb.base" ] || { echo "export: no $sb.base" >&2; return 1; }
  local rel tmp
  tmp="$(mktemp)"
  # Exclude build artifacts and utility catalogs. Regression from
  # Permutation postflight -> build_patch: postflight runs cargo
  # In the sandbox, target/ is filled UP before patch building, and find pulls
  # target/.rustc_info.json in patch. Export failed with "already exists",
  # but on success the branch would have build artifacts.
  ( cd "$sb" && find . -type f -not -path '*/target/*' -not -path '*/.git/*' -not -path './.night/runs/*' -not -path '*/node_modules/*' | sort ) > "$tmp"
  while read -r rel; do
    # find . outputs './x'; in label this gives 'a/./x', and git apply such path
    # rejects ("Invalid path"). Leading './' is removed.
    rel="${rel#./}"
    [ -n "$rel" ] || continue
    [ -f "$sb/$rel" ] || continue
    if [ ! -f "$sb.base/$rel" ]; then
      # NEW file: in the base it is not present, regular diff fails on the missing left side
      # side, and the file SILENTLY disappeared from the patch. For git, a new entity
      # is denoted /dev/null on the left — without this package creating a file,
      # would have been exported incompletely. (Caught by test T9b.)
      diff -u --label "/dev/null" --label "b/$rel" /dev/null "$sb/$rel" >> "$out" 2>/dev/null || true
      sha256sum "$sb/$rel" 2>/dev/null | awk -v r="$rel" '{print $1"  "r}' >> "$out.manifest" || true
    elif ! cmp -s "$sb.base/$rel" "$sb/$rel"; then
      diff -u --label "a/$rel" --label "b/$rel" "$sb.base/$rel" "$sb/$rel" >> "$out" 2>/dev/null || true
      sha256sum "$sb/$rel" 2>/dev/null | awk -v r="$rel" '{print $1"  "r}' >> "$out.manifest" || true
    fi
  done < "$tmp"
  rm -f "$tmp"
  [ -s "$out" ] && { echo "export: patch built ($out)"; return 0; }
  echo "export: no changes"; return 3
}

# sandbox_postflight — bring sandbox to a state that is actually usable
# merge: rustfmt, then clippy -D warnings.
#
# Origin (session #2): the worker does not launch fmt or clippy, so 2 of
# 5 first packets required manual changes to the integrator, and the clippy-error surfaced
# already after merge. Now it is caught before export.
sandbox_postflight() {
  local sb="$1"
  [ -f "$sb/Cargo.toml" ] || { echo "postflight: no Cargo.toml, skip"; return 0; }
  # IMPORTANT: only --check. There was something here before `cargo fmt --all`, which
  # OVERWRITES files. The patch has already been compiled from the output of the working
  # agent, therefore postflight checked the reformatted copy, and
  # exported the unformatted patch: gate reported «fmt clean»,
  # The code with 90 lines of comments was moved out. The check is required
  # read-only, otherwise it confirms the wrong artifact that is being moved.
  if ! ( cd "$sb" && cargo fmt --all -- --check ) > "$sb.postflight-fmt.log" 2>&1; then
    echo "FAILED(fmt): cargo fmt --check failed, export is prohibited" >&2
    head -15 "$sb.postflight-fmt.log" >&2
    return 5
  fi
  if ! ( cd "$sb" && cargo clippy --workspace --all-targets -- -D warnings ) > "$sb.postflight-clippy.log" 2>&1; then
    echo "FAILED(clippy): clippy -D warnings failed, export is prohibited" >&2
    head -15 "$sb.postflight-clippy.log" >&2
    return 5
  fi
  echo "postflight: fmt+clippy clean"
  return 0
}

sandbox_export() {
  local sb="$1" target="$2" repo="$3"
  local patch="$sb.run/sandbox.patch"

  # Path 1: patch is built during run (preferably -base is already removed).
  if [ ! -s "$patch" ]; then
    sandbox_build_patch "$sb" "$patch" >/dev/null 2>&1
  fi
  if [ ! -s "$patch" ]; then
    echo "export: no changes"
    return 3
  fi
  # Clean must be verified post-flight, otherwise code will be committed to the branch,
  # which does not pass gate.
  if ! sandbox_postflight "$sb"; then
    echo "export: postflight not passed, export is prohibited" >&2
    return 6
  fi

  # Patch must comply with VERIFIED sandbox. While .base is alive, the patch
  # is recompiled from the current state — the sandbox is the source of truth,
  # and an outdated patch cannot leave. If .base has already been deleted, correctness
  # is ensured in the dispatcher: postflight → build_patch → rm .base,
  # that is, the patch is removed already after successful verification.
  if [ -d "$sb.base" ]; then
    sandbox_build_patch "$sb" "$patch" >/dev/null 2>&1
  fi

  # The patch must comply with the sandbox after all checks: verify sha256
  # of each affected file with manifest, removed during patch building. Discrepancy
  # means that the sandbox was touched after the check, and such a
  # patch cannot be applied - exactly as the code went to the Canary, which the gate did not see.
  if [ -s "$patch.manifest" ]; then
    local sum rel now
    while read -r sum rel; do
      [ -n "${rel:-}" ] || continue
      now="$(sha256sum "$sb/$rel" 2>/dev/null | cut -d' ' -f1)"
      if [ "${now:-none}" != "${sum:-none}" ]; then
        echo "export: SANDBOX CHANGED after patch building ($rel), export is prohibited" >&2
        return 10
      fi
    done < "$patch.manifest"
  fi

  # The working tree must be CLEAN. Otherwise, commits will mix changes from a packet with
  # foreign uncommitted changes, and the diff will no longer be verifiable.
  if ! git -C "$repo" diff --quiet || ! git -C "$repo" diff --cached --quiet; then
    echo "export: working tree is not clean, refusal (otherwise the patch will mix with foreign changes)" >&2
    git -C "$repo" status --porcelain >&2
    return 7
  fi

  if git -C "$repo" rev-parse --verify --quiet "$target" >/dev/null; then
    echo "export: branch $target already exists, refusal (reusing branches is ambiguous)" >&2
    return 8
  fi

  # File names are taken FROM THE PATCH (lines '+++ b/<path>'), and added to the index
  # only those: `git add -A` would have grabbed external untracked files.
  local files orig
  files="$(awk '/^\+\+\+ /{sub(/^\+\+\+ b\//,""); print}' "$patch")"
  orig="$(git -C "$repo" rev-parse --abbrev-ref HEAD)"
  [ -n "$files" ] || { echo "export: no files in the patch"; return 9; }

  git -C "$repo" checkout -q -b "$target" || {
    echo "export: do not create a branch $target" >&2; return 1; }
  if ! git -C "$repo" apply "$patch"; then
    echo "export: patch did not apply, roll back to $orig" >&2
    git -C "$repo" checkout -q --force "$orig" 2>/dev/null
    git -C "$repo" branch -D "$target" >/dev/null 2>&1
    return 1
  fi
  # shellcheck disable=SC2086
  git -C "$repo" add -- $files
  if git -C "$repo" diff --cached --quiet; then
    echo "export: patch did not provide changes, roll back" >&2
    git -C "$repo" checkout -q --force "$orig" 2>/dev/null
    git -C "$repo" branch -D "$target" >/dev/null 2>&1
    return 9
  fi
  local -a git_ident=()
  if ! git -C "$repo" var GIT_AUTHOR_IDENT >/dev/null 2>&1 ||
     ! git -C "$repo" var GIT_COMMITTER_IDENT >/dev/null 2>&1; then
    git_ident=(-c user.name=stellwerk -c user.email=stellwerk@localhost)
  fi
  git -C "$repo" "${git_ident[@]}" commit -q -m "export: $target (stellwerk-dispatch)" \
    -m "Package moved from sandbox by default: sandbox_build_patch + postflight." \
    -m "Export-Limit-Waiver: no. Branch: $target" || {
      echo "export: commit not created" >&2
      git -C "$repo" checkout -q --force "$orig" 2>/dev/null; return 1; }
  git -C "$repo" checkout -q "$orig"
  echo "export: OK → branch $target (1 commit, $(printf '%s\n' "$files" | wc -l | tr -d ' ') files)); Working tree is returned to $orig"
  return 0
}
