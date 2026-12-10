# REFACTOR: the port of copyparty to Rust

## Why
copyparty (Python, ~38k lines; `httpcli`/`up2k`/`authsrv` alone ~18.5k) runs `files.example.org` behind
nginx + Authelia. The setup had four recurring problems:

- **Fragile downstream patches.** `~/Projects/_archive/copyparty-docker` AST-patches site-packages on every image
  build: share move/delete/copy (`ast_patch.py`, see its `PATCH-MAINTENANCE.md`), the Euro-Office WOPI
  host (`wopi_patch.py`) and office thumbnails (`office_thumb.py`). Every upstream release risks breaking them.
- **Uploads freeze during indexing.** The scanner/hasher holds `Up2k.mutex`/`reg_mutex`, which every upload
  handshake needs (10 s timeout → 503 "server busy"). The reference deployment worked around it with `nohash` on its media disks.
  This is the user's top pain point.
- **Weak containment.** Symlink containment is opt-in, and upstream itself says not to rely on it.
- **The UI scrapes HTML.** The Svelte UI scrapes three HTML pages and works around missing `?ls` fields.
- **A hidden shared bypass key.** Scripts get past Authelia through an invisible nginx key instead of
  per-client credentials.

## What changes (summary)
- One async process; per-file upload locks; the indexer runs without upload locks, at idle I/O priority.
- Containment by default via `resolve()` + `openat2`.
- The downstream patches become native features: shares as VFS nodes with r/w/m/d/g/dot grants, the
  WOPI host, and office thumbnails.
- Quirks are fixed server-side and the Svelte UI simplified to match. External clients stay wire-compatible.
- Native API tokens (`Authorization: Bearer fpt_…`) replace the nginx bypass key.
- A new Rust-owned database schema, with a one-shot importer for `shares.db`. The file index is rebuilt by a rescan.

## Base
Upstream [copyparty `deb0380`](https://github.com/9001/copyparty/commit/deb0380) (2026-11-18), vendored read-only alongside the port while it was written.

## Phase progress

| # | phase | state |
|---|---|---|
| 0 | repo bootstrap: workspace, `reference/`, `ui/` with history, docs, memory, scripts | **done** (session-001) |
| 1 | config + VFS + auth (parse the reference deployment's real config as a regression test) | **done** (session-001); HTTP wiring of auth lands with phase 2 |
| 2 | read path (GET/Range/sendfile, `?ls`, `?tree`, `?dl`, zip/tar), differential test vs upstream | **done** (session-001), except sendfile (measure first) |
| 3 | DB + indexer + search | **done** (session-001), except content hashing (needs the up2k wark, phase 4) |
| 4 | write path: up2k (gated by `ui/test/up2k-test.mjs` + `up2k-stress.mjs`), PUT, mv/cp/rm | up2k, PUT, bput, mkdir, new_md, tput, `act=zip`, mv/cp/rm, unpost, `?ups`/`?ru`, hash search, lazy hasher, `.PARTIAL` expiry, client `purl` fix **done**; gates re-run on the release build: `up2k-test.mjs` 17/17, `up2k-stress.mjs` 19/19; the differential test runs the same up2k session against upstream (identical warks and replies). **Phase 4 done.** |
| 5 | shares + importer; port `live_test.sh`, `escape_test.sh`, `symlink_test.sh` | **done** (importer still to run on a copy of the real `shares.db`) |
| 6 | thumbnails (incl. office, Euro-Office render) | **done** (sessions 001–002, design in [THUMBNAILS.md](THUMBNAILS.md)); release binary checked on real pictures, a video, a PDF, an MP3 cover and a folder cover; the Euro-Office render is tested against a fake converter only, the real one waits for phase 10 |
| 7 | WOPI + WebDAV | **done** (sessions 002–003). WebDAV ([WEBDAV.md](WEBDAV.md)): rclone (incl. FUSE mount) and KDE kio; davfs2 untested (needs root). WOPI ([WOPI.md](WOPI.md)): fake-editor tests + real binary; the real Euro-Office waits for the staging server (phase 10) |
| 8 | stock UI via minijinja | **done** (session 003): assets embedded, folder page, markdown viewer/editor (Notes widget `?edit`), control panel + login, shares page, overlay fixes; nonce CSP on all stock pages (SECURITY §30); browser test `ui/test/stock-smoke.mjs` green |
| 9 | API tokens + UI "Tokens" tab; UI quirk-removal; `ui-smoke.mjs` green | **done** (sessions 007): tokens, the `/.cpr/auth` gate, the tab (both apps), `[tokens]` + `file:` secrets ([TOKENS.md](TOKENS.md), [AUTOMATION.md](AUTOMATION.md)); `?scan`, `?stack`, `?idp`, `?h&j`; `?reload=cfg` answers "restart to apply" (a live reload must re-attach shares: follow-up); `web/` reads JSON instead of parsing the control panel and IdP pages |
| 10 | container + side-by-side deploy on `the staging server.` (the deployment's config repo change needs the user's approval) | |

## Phase 0 notes
- No `git subtree` on this machine, so `ui/` came in through `git filter-repo --to-subdirectory-filter ui` on
  a clone, then `git merge --allow-unrelated-histories`. All 19 UI commits are kept (`git log -- ui/`).
- `~/Projects/_archive/copyparty-ui` was **left in place** (not deleted); retiring it is the user's call.


## Phase 1 notes
- The user, mid-phase: port behaviour rather than transliterating the Python, and fix security
  problems along the way. The design notes are in [ARCHITECTURE.md](ARCHITECTURE.md); each fix is in
  [SECURITY.md](SECURITY.md).
- `crates/fp-config/tests/fixtures/the reference deployment.conf` is the the reference deployment config, rendered by hand from
  `services/apps/copyparty.nix`: disks `hdd0 hdd1 hdd2 ssd`, resolver `10.89.2.1`, fake admin password.
  Re-render it when the nix file changes. The test pins its exact warnings: `z` and `th-extract` are
  not implemented, and `rproxy: 1` is overridden.
- `fileparty -c <cfg> --check-config` prints the volumes, rules and warnings.
- Not in phase 1, by decision:
  - per-user and per-group volumes (`${u}`/`${g}`): an error; The reference deployment does not use them;
  - `--usernames` mode;
  - verifying scrypt/sha2 legacy hashes: an error that tells you to re-hash.


## Phase 2 notes
- **Differential test:** `tests/diff/differential.py [binary]` runs upstream (`python3 -m copyparty` from
  `reference/`; no podman needed, jinja2 is installed) and fileparty on the same fixture tree, then
  compares statuses, `?ls` (minus the `name`/`dt` we add), `?tree`, bodies and `Content-Range`. It
  covers percent, UTF-8 and `?`/`&` names, ranges, suffix ranges, `h` volumes, a private volume,
  dotfiles and auth.
  - Result: 0 unexpected differences; the 4 expected ones are the SECURITY.md §2/§6 answers.
  - Upstream removes write access from volumes on tmpfs unless `wram` is set, so the fixture config sets
    `wram`. Our config parser accepts `wram` with a "not implemented" warning; we do not drop write access.
- `?mime` is not ported: no consumer uses it, and it could turn an upload into same-origin HTML.
- Archive downloads stream through a bounded pipe. zip64 was checked by streaming a 4.5 GB sparse file
  into `bsdtar`. Never save such test output: `/tmp` is a 6.7 GB tmpfs and `/home` is 97 % full.

## Phase 3 notes
- **One index per volume root** (`fileparty-index.db`, WAL), in `<global hist>/<name>-<hash of root>/`, the
  volume's own `hist`, or `<root>/.hist`. Never `up2k.db`, so a side-by-side deploy can share `/cfg/hist`.
- **Schema** ([fp-db/src/schema.rs](../crates/fp-db/src/schema.rs)), migrations by `PRAGMA user_version`:
  - `files(id, dir, name, size, mtime, ino, hash, up_at, up_ip, up_by, tagged)`;
  - `tags(file → files.id ON DELETE CASCADE, k, v)`, where `v` is INTEGER/REAL/TEXT so `.dur > 300` compares
    numerically;
  - `dirs(path, parent, mtime, size, nfiles)` with recursive totals (upstream's `ds`).
  - Upstream keys tags by a 16-character hash prefix, so unhashed files cannot carry tags. Here tags hang off
    the row id.
- **Indexer** ([fp-db/src/scan.rs](../crates/fp-db/src/scan.rs)):
  - One thread per disk (`st_dev`) at nice 19 and I/O class IDLE.
  - Each round scans every due volume on the disk first, then reads tags, so a long ffprobe pass never delays
    another volume's scan. (The first version tagged volume A before scanning volume B; the real-data run caught
    it.)
  - A scan stats every file and diffs one folder at a time against the index, one transaction per folder.
  - Unchanged rows are not rewritten. Changed rows lose their hash and tags. Vanished folders are dropped with
    two index range deletes.
  - Totals are recomputed at the end of a scan.
  - Uploads take `Indexer::busy()` guards (phase 4); the scanner pauses between folders while any is held.
  - Not ported: upstream's full content hashing during the scan. Hashes come from uploads, plus a lazy hasher in
    phase 4.
- **Tags:** `ffprobe -of json` and the same normalisation as upstream (`mtag.py` `parse_ffprobe` and
  `normalize_tags`). Not ported: mutagen, and the Camelot rewrite of `key`.
- **Search:** see SECURITY.md §11–12 and API-COMPAT. It covers every readable volume, as upstream; the request
  path does not narrow it.
- **`?ls`** gets folder sizes and `.files` counts, file tags and `taglist` from one query per folder; a mount
  point shows its volume's totals.
- **Real-data measurements** (release build, read-only, index on tmpfs):
  - `~/Music`: 5,972 files and 1,338 folders in 0.3 s; an unchanged rescan in 0.11 s. ffprobe read
    2,786 media files in about 6.5 min at nice 19, beside a search every 0.5 s.
  - `~/Projects`: 3.36M files and 267k folders in 89 s (137 s before non-media files were marked
    "tagged" at insert and unchanged folder rows stopped being rewritten). The index is 980 MB, about
    290 bytes per file.
  - Search latency over 3.36M files with a search every 0.5 s through the whole scan: worst 0.57 s.
    A full-table `name like *x*` takes about 0.3 s; a scoped UI query that hit its limit took 0.37 s;
    `?ls` took about 1 ms throughout.
  - One search in the first run took 5 s, the reader busy timeout of the time, and one hit the 10 s
    deadline just after the first big scan. Neither recurred in 600+ probes. Readers now wait at most
    1 s, and a volume that cannot be opened is logged instead of being dropped silently.
- **Deferred:** `?scan`/`?h&j` scan status (the data exists: `Indexer::status()`); hash search (`{"srch":…}`)
  and the "upload during a forced rescan, handshake < 1 s" test, both phase 4; folder covers (`cv`), phase 6.

## Phase 4 notes
- **Move/copy/delete/unpost** live in `fp-up2k/src/fsops.rs`; HTTP in `fp-http/src/fsops.rs`.
  - Delete removes with cap-std handles (no path re-resolution between levels), counts files and folders,
    honours `lim`, forgets the index rows, and drops unfinished uploads under the path.
  - Move is one `renameat2(NOREPLACE)`; `EXDEV` falls back to copy + delete. Index rows are renamed in place
    (`move_file`/`move_subtree`, range updates on `dir`/`parent`/`path`) or carried into the target volume's
    index with hash, upload time, IP and account (`get_subtree` → `put_rows`), so dedup and unpost keep
    working after a move.
  - Copy walks the source with `Walker` (per-level permissions) and copies each file through a `.PARTIAL`
    keeping its mtime; rows carry the hash unless the size changed since indexing.
  - `?ups`/`?ru` read `files.up_at/up_ip/up_by` per indexed volume (`recent_uploads`), newest first.
- **fp-up2k** ([crates/fp-up2k](../crates/fp-up2k/src/lib.rs)) is the upload engine. Everything in it is
  blocking; the HTTP layer runs it on the blocking pool.
  - `proto.rs` holds the wire formats: chunk size, `ChunkHash`/`Wark` newtypes (validated at parse), and the
    stitched `X-Up2k-Hash` header. Unit tests compare warks with values computed by upstream's Python.
  - The registry is `Mutex<HashMap<(volume root, wark), Job>>`. The lock is held only for lookups and
    bookkeeping, never across I/O, hashing or SQLite. Upstream holds `Up2k.mutex` + `reg_mutex` across
    handshakes and its scanner (503 "server busy" after 10 s).
  - A chunk POST takes a `Lease` on its chunks (marked busy, released on drop), streams the body to a writer
    on the blocking pool, hashes as it writes, copies a repeated chunk to its other offsets, and confirms. The
    POST that confirms the last chunk finishes the upload: mtime set, `.PARTIAL` renamed over the reserved
    name, and the index row written with the wark as `hash`.
  - The final name is reserved by creating it empty at handshake time (as upstream), so two uploads never
    pick the same name.
  - Unfinished uploads are rows in the index's new `uploads` table (schema v2): written at the handshake,
    `need` refreshed at most every 5 s, deleted at finish. After a restart, the first touch of a volume loads
    them; one whose `.PARTIAL` is gone or the wrong size is forgotten. Chunks confirmed since the last save
    are simply asked for again. (Upstream pickles its whole registry to `up2k.snap` every 300 s.)
  - Dedup: SECURITY.md §18.
- **Scanner vs uploads:** a writer takes `Indexer::busy()` *before* touching the disk, which bumps an epoch.
  The scanner records the epoch before reading a folder and re-checks it inside its `BEGIN IMMEDIATE`. If an
  upload ran in between, it re-reads the folder instead of writing back a stale stat (which would have
  cleared the upload's hash). The scanner's end-of-scan totals pass used to be one transaction updating every
  folder row. It now computes without the write lock and writes only changed rows, 512 per short
  transaction, with a pause point between batches.
- **Measured:**
  - Gates against the release build: `up2k-test.mjs` 15/15, `up2k-stress.mjs` 19/19.
  - A handshake during a forced rescan of 20,000 files takes 2–10 ms, a whole 2 MiB upload about 0.3 s in a
    debug build. The test asserts the scan was running when the upload started.
  - An early version of that test measured 0.3–2.9 s. Instrumenting showed the server side took under
    1 ms: the time was the test's own SHA-512 in a debug build, plus argon2 for `?pw=` on every request
    under parallel tests. sha2 now builds optimised in dev too.
- **Whole-file writes** (PUT, multipart `bput`, the editor's `tput`) share `Up2k::store`
  ([store.rs](../crates/fp-up2k/src/store.rs)): the name is checked and reserved, the data goes to a
  `.PARTIAL` that is renamed into place when complete, the index gets a row. Upstream writes PUT and bput
  straight into the final name, so a reader (or `deploy.nix`) can see half a file, and a failed upload
  leaves one behind.
  - When the size is known up front (a PUT's Content-Length), the up2k chunk hashes are computed while
    writing, so the row carries a wark: an up2k upload of the same bytes later dedups against it.
  - HTTP side: [write.rs](../crates/fp-http/src/write.rs). Request bodies (PUT, multipart fields) reach the
    blocking writer through one helper, `pipe()`, the same bounded channel as chunk POSTs. Multipart parsing
    is the `multer` crate.
  - `tput` keeps old versions under the volume's hist folder: upstream's default (`md_hist=s`) creates a
    `.hist` folder next to the file, which at a volume root is our index folder.
- **Lazy content hasher** ([crates/fp-db/src/hash.rs](../crates/fp-db/src/hash.rs)): after each scan
  (and the tag pass) the disk's index thread hashes files whose row has no hash, at nice 19 / I/O idle,
  pausing every 8 MiB while uploads run. `nohash` (absolute path, as upstream) files are never read. A hash
  is written only if size, mtime and inode match the row before and after reading, and only if no upload
  wrote one meanwhile (`UPDATE … AND hash IS NULL`): no lock with uploads is needed. The wark function is
  injected (`Indexer::start_with(vfs, Some(fp_up2k::content_hash))`): fp-db does not depend on up2k.
  Status gains `unhashed` and the state `hashing`.
- **Hash search** shares the search core with the query search (`fp_db::search_hash`): same volumes,
  mount shadowing and dotfile rules; the wark is computed from `size` + `hash` like a handshake's.
- **Abandoned uploads expire** (`Up2k::expire`, every 10 min from `AppState::start_housekeeping`): no activity
  (handshake or chunk; `poke`, persisted in schema v3) for `snap-drop` minutes (1440) → the job and its row
  are dropped, the empty name reservation removed, and the `.PARTIAL` removed too. **Deviation (the user,
  2026-11-20):** upstream keeps a `.PARTIAL` holding data unless `rm_partial`; here it is deleted unless the
  volume has `keep_partial` (or `-rm_partial`): the client cannot resume an expired upload, so the bytes only
  leak disk, unseen. A `.PARTIAL` that never got data goes either way. "No data" is asked of the disk (a sparse file with 0 blocks), not of
  `need`: `need` is persisted at most every 5 s, and a test caught that trusting it after a restart deleted a
  `.PARTIAL` holding a chunk. Never-touched volumes are loaded first, so leftovers from before a restart
  expire too.
- **Found by the release-build gate** (both fixed, with tests):
  - Two connections opening a fresh index at startup (the indexer, and housekeeping's first `expire`) raced
    the migration ("duplicate column name: poke": uploads went unindexed). `migrate` now re-reads the version
    inside a `BEGIN IMMEDIATE`; `open_rw` sets the busy timeout first and retries the WAL switch, which SQLite
    answers "busy" at once instead of waiting. Regression test: 20 rounds of 4 concurrent openers.
  - A cancelled upload logged `ERROR internal error` (a 500): body-stream failures are now
    `ConnectionAborted` → `ApiError::ClientGone`, logged at info. The chunk handler uses the shared `pipe()`
    instead of its own copy of the loop.
- **Svelte client** encodes the server's raw `purl` per segment: a folder named with `#`, `?` or `%` broke the
  chunk URLs (and the silent bput fallback hid it). `ui/test/up2k-test.mjs` gained the case, asserting no
  fallback.

## Phase 5 notes (shares)
- **Design: a share is a jailed view, not a node.** `Vfs::resolve` of `/<shr>/<key>/<inner>` returns an
  ordinary `Resolved` of the *source* volume (`rem` source-relative, so the index, uploads and moves need
  no translation) with a `View { key, mount, jail, files, hidden }`. Every open goes through the shared
  folder as a capability (opened beneath the volume root), so the kernel keeps all access inside it;
  client-facing paths come from `Resolved::vpath()` / `vpath_of(rel)`, which also answer "not visible"
  for anything outside the jail (never leak a path outside the share in a message). Recursive move,
  copy and delete therefore work in shares without a single special case — the thing upstream (and the
  downstream AST patch, `~/Projects/_archive/copyparty-docker`) could not do.
- **Checked per request:** expiry; the owner still holding every granted permission (config groups now +
  IdP groups recorded at creation); no share of a share; file shares show only their names; other
  volumes' mount points below the share hidden at any depth; `.` only if granted.
- **`Shares`** (the live table, `Arc`, outlives snapshots like sessions) lives in `fp-vfs`;
  **`ShareDb`** (`fileparty-shares.db`, next to the indexes in global `hist` unless `shr-db`) in `fp-db`. The
  database is written first, then the table. `AppState::with_share_db` loads it; housekeeping prunes
  shares expired longer than `shr-rt` ago.
- **Importer:** `fileparty -c <cfg> --import-shares <upstream shares.db>`, read-only on the source,
  idempotent. Passwords: plaintext (`ah-alg none`) are hashed; `+…` hashes (`ah-alg argon2`, the reference deployment) are
  kept and verified with `ah-salt` like accounts. Rows that do not parse are reported, not guessed.
- **Passwords:** `fp_auth::ShareLock` in `Presented`: inside a password share, a presented password is
  tried against it first and unlocks only it (`Identity.share`); the caller's own identity is kept.
- **API:** `POST ?share` (move/delete grantable, random key when empty, fractional/numeric `exp`),
  `GET ?shares` (JSON), `POST ?eshare` (JSON; never-expiring stays never). `?srch`, `?ups`, `?ru` inside a
  share look at that share only, in share space (`Vfs::scopes`); search reads the source index through
  a subquery restricted to the jail, with `dir` rewritten, so `path` terms work in share space.
- **Config:** `shr-db`, `shr-adm` (a list), `shr-who`, `shr-rt`; `shr` must be one segment; a volume at or
  below it is an error.
- **Tests:** `fp-vfs/src/share_tests.rs` (jail, symlinks, passwords, expiry, owner, file shares, keys),
  `fp-auth` (share passwords), `fp-db/src/shares_tests.rs` (database, importer from a real-schema
  upstream db, `+…` hashes), `fp-http/tests/shares.rs` (the downstream `live_test.sh`,
  `escape_test.sh`, `symlink_test.sh` cases through the router: move/copy/delete in shares, folder
  moves, drop-boxes, symlink copy exfiltration, passwords, management, persistence). 123 tests.
- **UI (5c):** `listShares`/`editShare` use the JSON endpoints (no HTML scraping); search inside a share is
  the server's (the client-side `?ls` walk is gone); unlocking a share sends its password to the share
  root, not `/` (a share password is a wrong password anywhere else); the move/delete toggles no longer
  say "needs the patched server".
- **Gates (5c), debug build on :3999 with the built UI at `/ui`:** `ui/test/share-real.mjs` (new; Chromium:
  anonymous browsing of a share, server search in share space, password prompt wrong/right, no console
  errors) 11/11; `up2k-test.mjs` *through a share* (`UP2K_PREFIX=/share/u2`, new option) 17/17; a 12 MiB
  up2k upload into a write-only drop-box share arrived intact and could not be downloaded back (401).
  Server log clean.
- Not yet: share sessions for the stock UI's unlock form, the stock `?shares` HTML page (phase 8); running
  the importer on a copy of the reference deployment's real `shares.db` (needs the file from the server: phase 10 prep).

## Phase 7 notes
- Hand-written on quick-xml (`fp-dav`: xml, ms, lock) with the handlers in `fp-http/src/dav.rs`, so
  every operation goes through `resolve()`/up2k. Design, policies and client results: [WEBDAV.md](WEBDAV.md).
- up2k `mv`/`cp` gained `Existing::{Error, Replace}`: only WebDAV `Overwrite: T` replaces, by one
  `renameat2` over an existing file (upstream deletes first).
- New volume flags: `daw` (PUT replaces), `davauth` (401 for anonymous DAV so clients like kio sign in).
- Session 002 was killed by systemd-oomd mid-gate; session 003 added `docs/scripts/gate.sh` (memory-capped
  scope) and dev `debug = "line-tables-only"`, then re-ran the gate (158 tests, clippy clean) and the clients.

- WOPI (session 003): `fp-wopi` + `fp-http/src/wopi.rs`, decisions and differences in [WOPI.md](WOPI.md):
  sessions in `<hist>/fileparty-wopi.db` (hashed tokens, survive restarts), identity re-checked on every editor call,
  file ids from the real path, WOPI locks in the WebDAV lock table, PutFile through up2k (atomic, indexed),
  PUT_RELATIVE never overwrites, discovery cached and hardened, launch page under a nonce CSP.
- **Amendment to the original plan §Auth (the user, 2026-11-20, session 003):** fileparty stays behind the reference deployment's shared
  Authelia bypass key like the other seven `apiBypass` apps (freshrss, karakeep, paperless, tubearchivist,
  linkwarden, atlas, immich); nothing changes for clients at deploy. Phase 9 tokens, if done, are copyparty-only and
  **checked before Authelia is skipped**: nginx asks fileparty (an `auth_request` to a token-check endpoint)
  whether the token is real, instead of the original plan's "a `Bearer fpt_` header skips Authelia" — that would let anyone
  reach fileparty past Authelia without a secret, weaker than today's key. Dolphin/davfs2 could send a token as
  Basic auth with user `token` (nginx recognises the fixed prefix `Basic dG9rZW46Y3B0X`). The VPN path (Authelia
  `local` bypass + nginx `Remote-User: admin` for trustedNetworks) is unchanged; the trusted LAN hosts are fine as
  they are (the user).
- Found on the way: (1) replacing a file deleted it before the new one was written (SECURITY §28, fixed);
  (2) the access log printed WOPI access tokens (now redacted with `pw`, §29); (3) four copies of the
  `blocking` helper in fp-http merged into `run.rs`.

_Updated in session-003 — 2026-11-20 (phase 7 done: WebDAV + WOPI)._
