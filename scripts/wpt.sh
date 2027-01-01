#!/usr/bin/env bash
# WPT subset harness (leg 124, D131 — pin + enumeration; leg 128, D135 — the run half).
#
# Scope: pin verification, candidate-test enumeration, and the run half — the
# D131-recorded design wired end-to-end: a local static server (python3 stdlib,
# rooted at the checkout — WPT tests use root-relative URLs) + one headless
# browser run per test (`--wpt-run`: the real page-load chain + the bounded tick
# loop + the #summary verdict probe) + the verdict aggregation. The realm-side
# gates are closed through G7 (G1 at D133, G2–G6 at D132, G7 the load event at
# D134); G8 (postMessage/MessageChannel — the worker/iframe shapes) stands — the
# top-level DOM path measures without it (the D131 cycle-2 evidence).
#
# Usage:
#   scripts/wpt.sh verify                        # the checkout exists at the pinned commit
#   scripts/wpt.sh list [html|css|dom|all]       # enumerate candidate tests (one path per line)
#   scripts/wpt.sh run [html|css|dom|all] [options]
#       --limit N       run only the first N candidate tests (the default: all)
#       --budget MS     the per-test budget in ms (default: 15000 — covers the
#                       harness's normal 10 s timeout with margin, the D131
#                       measurement; the meta timeout=long shape stays a recorded
#                       refinement)
#       --port P        the static server's port (default: an ephemeral port)
#
# The run is a measurement, not a gate: the §1 "pinned WPT subset >=90%" is the
# Phase 7 finish-line measurement (D131) — the script reports the raw rate and
# exits 0 when the run completes. The per-test verdicts ride stdout; the browser
# and server stderr ride a run-log file (the path prints at the end).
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
REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# The per-test budget default mirrors the Rust-side default (crate::wpt::
# WPT_DEFAULT_BUDGET): the harness's normal timeout is 10 s (the D131
# measurement) — 15 s covers it with margin.
WPT_DEFAULT_BUDGET_MS=15000

die() {
  echo "wpt: $*" >&2
  exit 1
}

usage() {
  cat >&2 <<'USAGE'
usage: scripts/wpt.sh verify
       scripts/wpt.sh list [html|css|dom|all]
       scripts/wpt.sh run [html|css|dom|all] [--limit N] [--budget MS] [--port P]

  verify  the WPT_ROOT checkout exists and its HEAD is the pinned commit
  list    enumerate the candidate tests of the subset (paths, one per line;
          the per-directory counts go to stderr; default: all)
  run     run the candidate tests through the headless browser and report the
          verdicts (the D131-recorded design: the local static server + the
          per-test --wpt-run + the #summary verdict probe; the default budget
          covers the harness's normal 10 s timeout — see --budget/--limit/--port)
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
  local dir="all" limit="" budget_ms="$WPT_DEFAULT_BUDGET_MS" port=""
  while [ $# -gt 0 ]; do
    case "$1" in
      html | css | dom | all)
        dir="$1"
        ;;
      --limit)
        limit="${2:-}"
        [ -n "$limit" ] && [[ "$limit" =~ ^[0-9]+$ ]] && [ "$limit" -gt 0 ] \
          || die "--limit needs a positive integer"
        shift
        ;;
      --budget)
        budget_ms="${2:-}"
        [ -n "$budget_ms" ] && [[ "$budget_ms" =~ ^[0-9]+$ ]] && [ "$budget_ms" -gt 0 ] \
          || die "--budget needs a positive integer (ms)"
        shift
        ;;
      --port)
        port="${2:-}"
        [ -n "$port" ] && [[ "$port" =~ ^[0-9]+$ ]] && [ "$port" -ge 1 ] && [ "$port" -le 65535 ] \
          || die "--port needs a valid port number"
        shift
        ;;
      *) usage ;;
    esac
    shift
  done
  require_checkout

  # The browser binary: build once, then ride target/debug directly (the
  # workspace's default target directory — the same one `cargo run` rides).
  echo "wpt: building rowser-app..." >&2
  (cd "$REPO_ROOT" && cargo build --quiet -p rowser-app)
  local binary="$REPO_ROOT/target/debug/rowser-app"
  [ -x "$binary" ] || die "the rowser-app binary is missing at $binary"

  # The local static server (the D131 design: python3 stdlib, rooted at the
  # checkout — WPT tests use root-relative URLs like /resources/testharness.js).
  if [ -z "$port" ]; then
    port="$(python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1]); s.close()')"
  fi
  local server_log err_log
  server_log="$(mktemp)"
  err_log="$(mktemp)"
  python3 -m http.server "$port" --bind 127.0.0.1 --directory "$WPT_ROOT" \
    >"$server_log" 2>&1 &
  local server_pid=$!
  # shellcheck disable=SC2064  # the pid is the server this function started.
  # The logs stay (the run's diagnostics — the paths print at the end);
  # only the server dies with the run.
  trap "kill $server_pid 2>/dev/null || true" EXIT
  local ready=0 _i
  for _i in $(seq 1 50); do
    if python3 -c "import urllib.request, sys; urllib.request.urlopen('http://127.0.0.1:$port/', timeout=1); sys.exit(0)" \
      2>/dev/null; then
      ready=1
      break
    fi
    sleep 0.1
  done
  if [ "$ready" != 1 ]; then
    die "the static server did not come up on port $port (the log rides at $server_log)"
  fi
  echo "wpt: the static server serves $WPT_ROOT at http://127.0.0.1:$port" >&2

  # The candidate tests (the v0 enumeration convention).
  local -a tests=()
  while IFS= read -r path; do
    [ -n "$path" ] && tests+=("$path")
  done < <(enumerate_dir "$dir")
  if [ -n "$limit" ]; then
    tests=("${tests[@]:0:$limit}")
  fi
  local total="${#tests[@]}"
  [ "$total" -gt 0 ] || die "no candidate tests in $dir (the enumeration convention rides scripts/wpt.sh list)"

  # The per-test run: one headless browser process per test (the crash
  # isolation — a test that panics or hangs never takes the run down; the
  # `timeout` wrapper is the hang safety net over the runner's own budget).
  local pass=0 fail=0 timeout=0 error=0 i=0 rc verdict out path
  local watchdog_s=$((budget_ms / 1000 + 5))
  for path in "${tests[@]}"; do
    i=$((i + 1))
    rc=0
    out="$(timeout "$watchdog_s" "$binary" --wpt-run "http://127.0.0.1:$port/$path" \
      --budget "$budget_ms" 2>>"$err_log")" || rc=$?
    if [ "$rc" -eq 0 ]; then
      verdict="$(printf '%s\n' "$out" | sed -n 's/^wpt: \(PASS\|FAIL\|TIMEOUT\|ERROR\) .*/\1/p' | head -1)"
      if [ -z "$verdict" ]; then
        rc=1
        verdict="ERROR"
      fi
    elif [ "$rc" -eq 124 ]; then
      verdict="TIMEOUT"
    else
      verdict="ERROR"
    fi
    case "$verdict" in
      PASS) pass=$((pass + 1)) ;;
      FAIL) fail=$((fail + 1)) ;;
      TIMEOUT) timeout=$((timeout + 1)) ;;
      *) error=$((error + 1)) ;;
    esac
    echo "wpt: [$i/$total] $path $verdict"
  done

  # The aggregation — the measurement report (the §1 gate is the Phase 7
  # finish-line measurement, D131: the script exits 0 when the run completes).
  echo "wpt: run complete — $total candidate tests ($dir), budget ${budget_ms}ms per test"
  echo "wpt: PASS $pass  FAIL $fail  TIMEOUT $timeout  ERROR $error"
  local rate
  rate="$(python3 -c "print(f'{$pass * 100 / $total:.1f}')")"
  echo "wpt: pass rate ${rate}% ($pass/$total) — the §1 gate is >=90% (the Phase 7 finish-line measurement)"
  echo "wpt: the browser + server stderr log rides at $err_log / $server_log"
}

case "${1:-}" in
  verify) cmd_verify ;;
  list) shift; cmd_list "${1:-all}" ;;
  run) shift; cmd_run "$@" ;;
  *) usage ;;
esac