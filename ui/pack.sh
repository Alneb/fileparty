#!/usr/bin/env bash
# pack.sh — commit tracked changes, build, and produce the deploy artifact.
#
# copyparty-ui deploys as a folder of static files: `dist/` is mounted into a
# copyparty volume and served same-origin (see README). So "packing" means
# producing a tarball of dist/ that can be dropped onto the server.
#
# What it does, in order:
#   1. Commits ONLY files git already tracks (`git commit -am`), never staging
#      new/untracked files — same convention as the other projects here.
#   2. Runs the up2k end-to-end test IF a copyparty is reachable, so a broken
#      uploader cannot be packed silently. Skipped (loudly) when none is up.
#   3. Builds dist/ and tars it into copyparty-ui-dist.tar.gz.
#   4. Refreshes docs/HISTORY.md from the git log.
#
# Usage:  ./pack.sh ["commit message"] [test-server-url]
set -euo pipefail
cd "$(dirname "$0")"

msg="${1:-wip $(date '+%Y-%m-%d %H:%M')}"
test_srv="${2:-http://127.0.0.1:3923}"
out="copyparty-ui-dist.tar.gz"

# ── 1) commit tracked modifications only ────────────────────────────────────
if [ -n "$(git status --porcelain --untracked-files=no)" ]; then
  git commit -am "$msg"
  echo "✓ committed tracked changes: $msg"
else
  echo "· no tracked changes to commit"
fi

# ── 2) upload regression test, when a server is available ───────────────────
# Uploads are this project's most fragile surface; never pack a broken one.
if curl -fsS -m 3 -o /dev/null "$test_srv/?ls" 2>/dev/null; then
  echo "· running up2k end-to-end test against $test_srv"
  node test/up2k-test.mjs "$test_srv"     # non-zero exit aborts via set -e
  echo "✓ up2k test passed"
else
  echo "!! SKIPPING up2k test — no copyparty at $test_srv" >&2
  echo "!! start one with:  python3 -m copyparty -i 127.0.0.1 -p 3923 -v /tmp/cp::rwmd --wram" >&2
fi

# ── 3) build + tar the deploy artifact ──────────────────────────────────────
npm run build
rm -f "$out"
tar -czf "$out" dist
echo "✓ wrote $out ($(du -h "$out" | cut -f1))"
echo "  deploy: copy dist/ (or extract this tar) into the copyparty volume served as /ui"

# ── 4) refresh the git-log doc ──────────────────────────────────────────────
# local bookkeeping; absent from the published repo
[ -f docs/scripts/update-history.sh ] && bash docs/scripts/update-history.sh
