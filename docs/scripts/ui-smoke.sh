#!/usr/bin/env bash
# The web UI's browser smoke suite (web/test/ui-smoke.mjs) against a throwaway local fileparty.
#
# The suite needs: a data folder with README.md starting "# Smoke" and a folder sub/, the file
# index (--e2ds, for the find-copies step), its own hist folder, and the account tok:tokpassword
# (the API-token step signs in with ?pw=tokpassword). Session 008 found this setup recorded only
# in an old session log; it lives here now.
#
# Usage: bash docs/scripts/ui-smoke.sh [fileparty binary]   (default: target/debug/fileparty)
# Run `npm run build` in web/ and rebuild the binary first: the binary embeds web/dist.
set -euo pipefail
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
bin="$(realpath "${1:-$root/target/debug/fileparty}")"
port="${SMOKE_PORT:-3928}"
work="$(mktemp -d "${TMPDIR:-/tmp}/fileparty-smoke.XXXXXX")"
trap 'kill "$pid" 2>/dev/null || true; rm -rf "$work"' EXIT

echo "== ui-smoke: data and hist in $work"
mkdir -p "$work/data/sub" "$work/hist"
printf '# Smoke\nhello\n' > "$work/data/README.md"

echo "== ui-smoke: starting $bin on :$port (log $work/server.log)"
"$bin" -p "$port" --e2ds --hist "$work/hist" -a tok:tokpassword -v "$work/data:files:rwmd" > "$work/server.log" 2>&1 &
pid=$!
for _ in $(seq 50); do curl -fsS "http://127.0.0.1:$port/.cpr/health" >/dev/null 2>&1 && break; sleep 0.2; done

echo "== ui-smoke: running the suite"
cd "$root/web"
set +e
node test/ui-smoke.mjs "$work/data" "http://127.0.0.1:$port"
rc=$?
set -e
[ $rc -eq 0 ] || { echo "== ui-smoke: FAILED (exit $rc); server log tail:"; tail -20 "$work/server.log"; }
exit $rc
