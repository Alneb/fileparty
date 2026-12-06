#!/usr/bin/env bash
# Coverage-guided fuzzing of one parser (audit §2, stage 2), in a memory-capped systemd scope
# like gate.sh: on memory pressure systemd-oomd kills the whole cgroup, and without the scope
# that was the terminal running Claude (2026-11-20). libFuzzer's own -rss_limit_mb stops a
# single runaway input below the scope's cap, and reports it as a finding.
# Usage: bash docs/scripts/fuzz.sh <query|config> [seconds=300]
# Needs: nightly toolchain + cargo-fuzz. Corpus: local/fuzz/corpus/<target> (kept between runs,
# not committed); crashes: fuzz/artifacts/<target>/. Log: local/fuzz-<target>.log
set -u
cd "$(dirname "$0")/../.."
target=${1:?usage: $0 <query|config> [seconds]}
secs=${2:-300}
JOBS=${FUZZ_JOBS:-4}
MEM_HIGH=${FUZZ_MEM_HIGH:-3G}
MEM_MAX=${FUZZ_MEM_MAX:-4G}
corpus=local/fuzz/corpus/$target
mkdir -p "$corpus"
log=local/fuzz-$target.log
echo "== fuzz $target for ${secs}s (-j $JOBS build, MemoryHigh=$MEM_HIGH MemoryMax=$MEM_MAX) → $log"
systemd-run --user --scope -q --unit="fp-fuzz-$target-$$" \
  -p MemoryHigh="$MEM_HIGH" -p MemoryMax="$MEM_MAX" -p MemorySwapMax=1G \
  env CARGO_BUILD_JOBS="$JOBS" nice -n 15 \
  cargo +nightly fuzz run --fuzz-dir fuzz "$target" "$corpus" -- \
    -max_total_time="$secs" -rss_limit_mb=2048 -max_len=4096 -print_final_stats=1 \
  > "$log" 2>&1
rc=$?
if [ $rc -eq 0 ]; then echo "== fuzz $target: no crash in ${secs}s"; else
  echo "== fuzz $target: FAIL (exit $rc; 137 = killed by the memory cap)"; fi
grep -E '^(#[0-9]+.*DONE|stat::number_of_executed_units|stat::peak_rss_mb)|cov:' "$log" | tail -4
exit $rc
