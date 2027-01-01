#!/usr/bin/env bash
# WPT subset harness — v0 (leg 124, D131).
#
# Scope: pin verification + candidate-test enumeration. The run half (per-test
# windowed execution + verdict extraction) is NOT wired yet — the measured
# realm gap map in docs/decisions.md D131 (G1–G7) gates it: the realm skips
# external <script src> (crates/rowser-script/src/scripts.rs) and lacks the
# globals testharness.js needs (self, the window-hierarchy globals,
# createElementNS, getElementsByTagName, readyState, the load event), so no
# WPT test can run until those land.
#
# Usage:
#   scripts/wpt.sh verify                 # the checkout exists at the pinned commit
#   scripts/wpt.sh list [html|css|dom|all]  # enumerate candidate tests (one path per line)
#
# Environment:
#   WPT_ROOT  the pinned web-platform-tests checkout
#             (default: /home/darthrax/dev/wpt-pin)
#
# A candidate test is an *.html file under a subset directory that references
# testharness.js (the v0 enumeration convention — .ini metadata and manual-test
# filtering are recorded refinements in D131, not implemented here).
set -euo pipefail

WPT_ROOT="${WPT_ROOT:-/home/darthrax/dev/wpt-pin}"
PINNED_COMMIT="52f566c6b35484e59055aabe7ec7314bc90188a1"
ALL_DIRS=(html css dom)

die() {
  echo "wpt: $*" >&2
  exit 1
}

usage() {
  cat >&2 <<'USAGE'
usage: scripts/wpt.sh verify
       scripts/wpt.sh list [html|css|dom|all]

  verify  the WPT_ROOT checkout exists and its HEAD is the pinned commit
  list    enumerate the candidate tests of the subset (paths, one per line;
          the per-directory counts go to stderr; default: all)
USAGE
  exit 1
}

require_checkout() {
  if [ ! -e "$WPT_ROOT/.git" ]; then
    die "no WPT checkout at $WPT_ROOT (set WPT_ROOT to the pinned checkout)"
  fi
}

cmd_verify() {
  require_checkout
  local head
  head="$(git -C "$WPT_ROOT" rev-parse HEAD)"
  if [ "$head" != "$PINNED_COMMIT" ]; then
    die "checkout HEAD is $head — the pin is $PINNED_COMMIT (docs/decisions.md D131); re-clone or move the checkout"
  fi
  echo "wpt: pin OK — $WPT_ROOT @ $head"
}

enumerate_dir() {
  # One candidate test per line, repo-relative (e.g. html/dom/...); grep's
  # no-match exit is not a failure — an empty directory enumerates empty.
  (
    cd "$WPT_ROOT"
    grep -rl --include='*.html' 'testharness\.js' "$1" 2>/dev/null || true
  )
}

cmd_list() {
  local dirs=("${ALL_DIRS[@]}")
  case "${1:-all}" in
    all) dirs=("${ALL_DIRS[@]}") ;;
    html | css | dom) dirs=("$1") ;;
    *) usage ;;
  esac
  local total=0
  for dir in "${dirs[@]}"; do
    require_checkout
    [ -d "$WPT_ROOT/$dir" ] || die "the subset directory $dir is missing from the checkout (sparse-checkout set html css dom resources common)"
    local count=0
    while IFS= read -r path; do
      [ -n "$path" ] || continue
      echo "$path"
      count=$((count + 1))
    done < <(enumerate_dir "$dir")
    echo "wpt: $dir — $count candidate tests" >&2
    total=$((total + count))
  done
  echo "wpt: total — $total candidate tests" >&2
}

cmd_run() {
  die "the run half is not wired yet — the measured realm gap map in docs/decisions.md D131 (G1–G7) gates it; the run-half design (local static server + windowed Xvfb runs + the Realm::evaluate verdict probe) is recorded there for the successor"
}

case "${1:-}" in
  verify) cmd_verify ;;
  list) shift; cmd_list "${1:-all}" ;;
  run) shift; cmd_run ;;
  *) usage ;;
esac