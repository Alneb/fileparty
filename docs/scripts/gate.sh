#!/usr/bin/env bash
# Gate: clippy -D warnings + workspace tests, niced, in a memory-capped systemd scope.
# Why the scope: on memory pressure systemd-oomd kills the *whole* cgroup under pressure —
# without it that was the terminal tab running Claude (2026-11-20, twice). In its own scope the
# build is throttled at MemoryHigh and, worst case, only the build is killed.
# Usage: bash docs/scripts/gate.sh [test|clippy|js|all]   (default all). Logs: local/gate-*.log
# js: the server-free node unit tests of both apps (web/test, ui/test *-test.mjs that drive no
# browser and need no server, picked by shape: no playwright, no up2k harness). The up2k test
# needs a server and was found broken by hand (session 006); these must never rot that way.
set -u
cd "$(dirname "$0")/../.."
mkdir -p local
what=${1:-all}
JOBS=${GATE_JOBS:-6}
MEM_HIGH=${GATE_MEM_HIGH:-5G}
MEM_MAX=${GATE_MEM_MAX:-7G}

run() { # name, cargo args...
  local name=$1; shift
  local log=local/gate-$name.log
  echo "== $name: cargo $* (-j $JOBS, MemoryHigh=$MEM_HIGH MemoryMax=$MEM_MAX) → $log"
  systemd-run --user --scope -q --unit="fp-gate-$name-$$" \
    -p MemoryHigh="$MEM_HIGH" -p MemoryMax="$MEM_MAX" -p MemorySwapMax=2G \
    env CARGO_BUILD_JOBS="$JOBS" nice -n 15 cargo "$@" > "$log" 2>&1
  local rc=$?
  if [ $rc -eq 0 ]; then echo "== $name: PASS"; else
    echo "== $name: FAIL (exit $rc; 137 = killed by the memory cap)"; tail -20 "$log"; fi
  return $rc
}

js() {
  local log=local/gate-js.log n=0 bad=0
  echo "== js: node unit tests (web/test, ui/test) → $log"
  : > "$log"
  for t in web/test/*-test.mjs ui/test/*-test.mjs; do
    grep -qE 'playwright|installShims' "$t" && continue
    n=$((n + 1))
    if node "$t" >> "$log" 2>&1; then :; else bad=$((bad + 1)); echo "   FAIL $t"; fi
  done
  if [ $bad -eq 0 ] && [ $n -gt 0 ]; then echo "== js: PASS ($n files)"; else echo "== js: FAIL ($bad of $n files)"; return 1; fi
}

rc=0
case $what in
  clippy) run clippy clippy --workspace --offline --all-targets -- -D warnings || rc=1 ;;
  test)   run test test --workspace --offline || rc=1 ;;
  js)     js || rc=1 ;;
  all)    js || rc=1
          run clippy clippy --workspace --offline --all-targets -- -D warnings || rc=1
          run test test --workspace --offline || rc=1 ;;
  *) echo "usage: $0 [test|clippy|js|all]"; exit 2 ;;
esac
[ $rc -eq 0 ] && echo "GATE: PASS" || echo "GATE: FAIL"
exit $rc
