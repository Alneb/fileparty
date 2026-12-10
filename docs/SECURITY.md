# Security: what fileparty does differently from upstream, and why

Each entry gives upstream's behaviour (`reference/copyparty/`, deb0380), the risk it carries, what
fileparty does instead, and where the tests are. Wire formats that external clients depend on
are kept (see [API-COMPAT.md](API-COMPAT.md)); what changes is the mechanism behind them.

The user's direction, 2026-11-20: "improve the logic and the architecture dont just copy the code
of python into rust" and "fix security problems".

## Phase 1: config, VFS, auth

### 1. Containment is on by default and done by the kernel
- **Upstream:** a file path is `realpath`'d in userspace and then prefix-checked against the
  volume, and only when the opt-in symlink checks are enabled. Upstream's own docs say not to rely
  on it. Even when enabled, it is a check-then-open race: swap a symlink between the check and the
  open and the open escapes the volume.
- **Here:** every open goes through `fp_vfs::Resolved`, which opens through `cap-std` relative to
  a handle on the volume root (`openat2(RESOLVE_BENEATH)` on Linux, with a checked component-wise
  fallback). The kernel refuses any `..` or symlink step that would leave the root, atomically.
  There is no path string a handler could open directly. The opt-out is a volflag named
  `follow-symlinks`, so the danger is visible in the config.
- **Absolute symlinks inside the volume (session 008):** RESOLVE_BENEATH refuses every
  *absolute* symlink, even one pointing inside the volume. Link farms write absolute links
  (the reference deployment's `hdd2/YouTube_symlinks/<channel>/*` → `/w/hdd2/YT/…`: 27 231 files that upstream
  served and fileparty hid). Now, when a contained open fails, `fp-vfs/src/abslink.rs` reads
  the links along the path (`readlinkat` on a parent opened beneath the jail). At the first
  absolute link whose *lexically normalised* target starts with the jail's absolute path (the
  config spelling or the canonical one), it swaps in the jail-relative remainder and opens
  beneath again, at most 8 hops. Containment is unchanged: the retry is still RESOLVE_BENEATH,
  so a target outside the jail, `..` climbing out, or a later link pointing elsewhere still
  fails. For a share, the jail is the shared folder, not the volume. Test:
  `fp-vfs` `absolute_symlinks_inside_the_volume_work`. The indexer still does not follow
  symlinks, so such folders list their files but show size 0 / no `.files` count (upstream
  counts them twice).
- **Submounts:** mounts are not blocked. In the the reference deployment deployment they are the container's bind
  mounts, one per pool, which config volumes already cover. A mount that appears *inside* a volume
  is followed normally: RESOLVE_BENEATH stops `..` and symlinks leaving the root, not crossing
  mount points (that would be RESOLVE_NO_XDEV, which we do not set). The user, 2026-11-20: "i mean
  submounts is more of a docker thing and it is already supported".
- **Volume root handle:** the root is opened for each operation, not cached at startup. A disk
  or FUSE mount (gocryptfs) that appears on top of the root later is then what we see, not the
  empty directory underneath it.
- Tests: `fp-vfs` `symlinks_cannot_escape_by_default` (relative, absolute and directory escapes),
  `symlinks_inside_the_volume_work`, `follow_symlinks_is_an_explicit_opt_out`.

### 2. Private volumes cannot be probed
- **Upstream:** 403 and 404 differ, so anyone can tell that `/log` or `/.deploy` exists.
- **Here:** the answer depends only on who is asking, never on what exists. Every case is decided
  before the filesystem is touched:
  - **Anonymous callers** get 401 for every refusal. Clients read 401 as "sign in first".
  - **Signed-in callers** get 404 for a volume they have no permission on, or a dotfile without
    `.`, exactly as for a missing path.
  - **403** goes only to signed-in callers who can see the volume but lack the permission needed.
  - **Dotfiles by name:** reading `/x/.foo` needs `.` as well. In upstream, `.` only affects listings,
    and anyone with `r` can fetch a dotfile whose name they know. The reference deployment's `@user` has no `.` on the
    disks, so upstream never lists dotfiles to them either; no client is known to depend on fetching
    unlisted dotfiles.
  - **Listings:** dot-named mount points such as `/.deploy` are left out unless the identity has
    `.` on them.
- Tests: `perms_are_evaluated_per_identity`, `mount_children_hide_private_and_dot_volumes`,
  `private_volumes_and_escapes_look_missing`, `auth_errors_are_typed`; the differential test lists these
  answers as EXPECTED.

### 3. The cookie is a session token, never a password
- **Upstream:** `cppwd`/`cppws` holds the plaintext password unless the sessions DB is on, so a
  stolen cookie jar or a proxy log yields the password itself.
- **Here:**
  - The cookie value is a random 256-bit token (`fps_…`). The server stores only its SHA-256
    (`TokenDigest`; the token is a separate type that is never stored), in memory and in
    `<hist>/fileparty-sessions.db` (0600), with a sliding idle expiry (`logout`) and an absolute one
    (`logout-max`). Revocable one at a time (logout, `?pw=x`) or per user (log out everywhere,
    `chpw`); at most 32 per user. Cookie: `HttpOnly; SameSite=Lax; Path=/; Max-Age`, `Secure` over
    TLS. See [REFACTOR-login-sessions.md](REFACTOR-login-sessions.md) (session 008).
  - A cookie that is not a valid session is cleared and **never tried as a password**. That
    closes a guessing channel the ban counter could not see. Counting it instead would let a
    stale cookie ban its own user through a page's parallel requests.
  - Browsers that still hold an upstream password cookie sign in once more after the switch.
    Behind Authelia nobody notices, because the IdP headers sign them in.
- Tests: `cookie_is_a_session_token_only`, `sessions::tests::*` (persistence, expiry, cap),
  `fp-http/tests/login.rs`, `web/test/login-test.mjs`.

### 4. Password hashes have per-hash salts; no plaintext cache
- **Upstream:** with `ah-alg`, one global salt is used for every account, so equal passwords
  give equal hashes. Login maps `hash(pw) → user` through a dict cache keyed by the
  **plaintext** password.
- **Here:**
  - Plain-text config passwords are hashed at load into argon2id PHC strings, each with its own
    random salt. Only the hash is kept.
  - Password-only login (`?pw=`, `PW:`, the login form) checks every account. The result is
    cached under an HMAC of the password with a per-process random key.
  - Passwords over 255 bytes are refused before hashing.
  - Upstream's `+…` hashes are still verified (argon2 only, given `ah-salt`), compared in
    constant time, so existing configs keep working.
- Tests: `plain_passwords_are_hashed_with_unique_salts`, `legacy_upstream_hash_verifies`
  (vector made with python argon2-cffi).

### 5. Basic auth with a username checks that account
- **Upstream:** Basic `user:pw` ignores the user and tries `user:pw`, `pw` and `user` each as a
  bare password, so `bob:<admin's password>` signs in as admin.
- **Here:** if the part before the colon names an existing account, only that account's
  password is checked. Upstream's forms (`pw`, `pw:x`, `x:pw`) still work when the user part is
  not an account.
- Test: `password_sources`.

### 6. A wrong explicit password is an error
- **Upstream:** a wrong `?pw=`, `PW:` or Basic password silently continues as anonymous (200
  with an empty view), so clients cannot tell a typo from an empty folder.
- **Here:** it returns `AuthError::WrongPassword`, which becomes 401 for API calls in phase 2, and
  it counts toward the ban. Exception: when a trusted IdP header identifies the user, the IdP
  wins, so a stale script password behind Authelia does not lock the person out.
- Tests: `wrong_password_is_an_error_and_bans`, `idp_wins_over_a_stale_explicit_password`.

### 7. The client IP cannot be chosen by the client
- **Upstream:** `rproxy: N` takes the Nth `X-Forwarded-For` entry. The reference deployment runs `rproxy: 1`,
  which is the left-most entry, and the client writes that one itself. A client could pick its
  own IP to dodge bans, or get someone else banned.
- **Here:** the header is read only when the TCP peer is in `xff-src`. The chain is walked from
  the right, skipping trusted proxies, and the first untrusted hop is the client. A malformed
  entry stops the walk at the last hop we trust. `rproxy: 1` produces an "overridden for
  security" startup warning. Bans are keyed by this IP, per /64 for IPv6.
- Tests: `client_ip::*`, `client_ip_comes_from_the_right_of_the_chain`,
  `bans::ban_after_n_failures_per_prefix`.

### 8. IdP headers: trusted peer and valid names only
- **Kept from upstream:** `Remote-User`/`Remote-Groups` are honoured only from an `xff-src`
  peer.
- **Added:**
  - Only the **direct TCP peer** counts.
  - The user name must be a valid name: no `,`, `:`, `/`, `@` prefix, control characters or `*`.
  - Groups are matched at request time, so an IdP user needs no config re-parse; upstream
    re-parses the whole config on every new IdP user.
- Test: `idp_only_from_the_trusted_proxy`.

### 9. Secrets stay out of logs
- `Secret`'s `Debug` prints `<redacted>`, and `SessionToken` implements neither `Debug` nor
  `Display`.
- Test: `accounts_and_groups_keep_the_secret_out_of_debug`.
- The access log (`target: access`) rebuilds the query without `pw`. Upstream logs the full URL.
  Checked with the real binary: neither a right nor a wrong password appears in the log.

### 10. Config mistakes are loud
- **Upstream:** unknown volflags are stored and silently ignored.
- **Here:**
  - Unknown options and volflags produce startup warnings with file:line. The the reference deployment test pins
    the exact warning set.
  - A `@group` in `accs:` that no `[groups]` section defines, with no IdP groups header, is an
    error; upstream's typo would silently grant nothing.
  - Volume paths must be absolute.
  - Includes are limited to 16 levels, and include cycles are errors.

## Phase 3: index and search

### 11. Search queries are parsed, never pasted into SQL
- **Upstream:** the query text is spliced into the SQL string piece by piece (values are bound,
  but keys and operators are copied in after a prefix match), and SQLite's precedence decides
  what `a or b and c` means. `%` and `_` in a value act as LIKE wildcards.
- **Here:** a tokenizer and a recursive-descent parser build a tree; every value *and tag name*
  is a bound parameter. Limits: 4 KiB of query, 64 comparisons, nesting depth 32. LIKE
  metacharacters in values are escaped; only `*` is a wildcard.
- Each search has a 10 s deadline enforced inside SQLite (progress handler), at most 2 run at
  once; a caller that waits more than 3 s for a slot gets 429.

### 12. Search results are re-checked against the live permissions
- Every hit is re-resolved: the folder must still belong to the volume whose index produced it
  (a sub-volume mounted over it, which the caller may not be able to read, wins), and dotted
  paths need `.`. A stale or wrong index cannot leak a path.

### 13. The indexer stays inside the volume
- Folders are opened through cap-std beneath the volume root; symlinks are neither followed nor
  indexed. ffprobe is given the file the indexer already opened (as its stdin, read through
  `fd:`), not a path, so a symlink swapped in during the scan cannot make it read outside the
  volume, and it runs in the thumbnailer's sandbox, unable to open anything else (§45).
- ffprobe runs with a 60 s limit, its output is capped at 4 MiB, and it inherits the indexer
  thread's nice 19 / idle I/O class.
- The index lives in `fileparty-index.db` (upstream's `up2k.db` is never touched), under a per-volume
  folder name derived from a hash of the volume root, so volumes cannot overwrite each other's
  index through a shared `hist`.

### 14. The hist folder is server state, refused to everyone
- **Found by the differential test:** with no `hist` configured, the index lives in `<volume>/.hist`, and a
  user with `.` saw `.hist/` in listings and could download `fileparty-index.db`. The index holds every file name
  (including folders shadowed by private sub-volumes), and from phase 4 on, uploader IPs.
- **Here:** each volume knows its hist folder (`fp_vfs::Volume::hist`, `hist_rel`). `resolve()` refuses
  it and everything below it for every identity, admins included. `list()` leaves it out, so listings,
  `?tree`, archives and the indexer never see it.
- Search leaves dotfiles out unless the volume sets `dotsrch` (and the caller has `.`), as upstream.

## Phase 4: write path

### 15. Upload names are refused, not rewritten
- **Upstream:** the handshake name is sanitised silently: NUL becomes `_`, and everything up to the last `/`
  is dropped.
- **Here:** a name that is empty, `.`, `..`, or contains `/` or a control character is a 400. So is one
  longer than 215 bytes, which keeps room for the collision suffix and `.PARTIAL` under NAME_MAX. A file
  never lands under a name its uploader did not choose.
- The target folder goes through `resolve()` with `w`, like every other access. The hist folder and
  dotted folders without `.` are therefore refused too (dot *names* are allowed with `w`, as upstream).

### 16. The chunk list must fit the file, and every chunk POST is measured first
- **Upstream** takes the handshake's chunk list as given. Chunk offsets are `index × chunksize`, so a list
  longer than the size implies makes the server write past the end of the file it announced.
- **Here:** the list must have exactly `ceil(size / chunksize)` entries, each a 44-character hash.
- A chunk POST's Content-Length must equal the bytes of the chunks it names before anything is written; a
  missing length is a 411. A body shorter or longer than announced is refused, and only the chunks that
  arrived whole and hashed right are kept.
- The body streams to disk through a channel of 8 frames: memory per POST stays small however big the chunk.

### 17. A write-only uploader cannot set a folder's readme
- As upstream (`FN_EMB`): without `r`, an upload named `README.md`, `PREADME.md`, `.prologue.html` or
  `.epilogue.html` (any case) is stored as `_wo_<name>`. It cannot put content into the page readers see.

### 18. Dedup trusts the index only when the disk agrees
- An upload whose content the index already knows is copied server-side instead of received.
- **Upstream** either trusts the index (`safededup` < 10), or re-hashes the whole candidate file under its
  global lock (the default, 50). It also links duplicates as symlinks when `dedup` is on.
- **Here:** a candidate is used only when its size, mtime and inode still match the row that carries the
  hash; otherwise its hash is cleared and the next candidate is tried. No re-hash, and no global lock.
- The copy is a plain file (`copy_file_range`, which is a reflink on btrfs and xfs). No symlinks, so a later
  delete or move of the original never breaks the duplicate.

### 19. Replacing needs `d`
- As upstream: `replace` in a handshake counts only if the uploader may delete in that folder (except
  `skip`, which only refuses).

### 20. Moves never overwrite, and never cross a volume boundary silently
- **Upstream** checks that the target does not exist and then renames, which races with another writer
  (the loser's file is replaced). A folder moves file by file.
- **Here:** `renameat2(RENAME_NOREPLACE)`: the kernel refuses an existing target, "mv2: target file
  exists". A folder moves in one rename. Only across filesystems (`EXDEV`) is it copied, through
  `.PARTIAL` files, then removed.
- Delete and move refuse a folder that holds another volume's root or a hist folder, or that has a volume
  mounted below it (`Vfs::has_volume_below`): the caller's permission on this volume says nothing about
  the other one. Copy walks in vpath space instead, so every level is permission-checked on its own,
  dotfiles only with `.`.

### 21. Unpost is checked against the index, per IP and account
- An uploader without `d` may delete their own upload: `w` on the folder, and the index row must name the
  same IP **and** account, within `unpost` seconds (12 h). This is upstream's default `unp-who=1`; the
  looser modes (IP only, account only) are not offered. An unfinished upload of the same uploader is
  cancelled, its `.PARTIAL` removed. Folders cannot be unposted.
- `?ru` shows the uploader's IP and account only to admins of the volume; others see `(You)`/`(?)`, and
  no times unless `ups-when` is set (as upstream). Dot paths are hidden without `.`.

### Known, accepted
- Folder totals in `?ls` (`sz`, `.files`) include dotfiles even for callers without `.`, as
  upstream: the count and size of hidden files below a folder are visible, their names are not.

## Phase 5: shares

### 22. A share is a jail, not a re-pointed node
- upstream mounts a share as a synthetic VFS node whose `get_dbv` is swapped to point at the source
  volume. Recursive code that drops to the source volume and re-checks there either fails (its folder
  move/copy in shares asserts, delete is blocked) or, once patched downstream to work, needed `--xvol
  --xdev` to keep symlinks from reaching outside. Even with those, a single-file **copy through an absolute
  symlink** in a shared folder exfiltrated the target (found by the downstream `symlink_test.sh`; also in
  unpatched upstream).
- Here a share resolves to an ordinary location of the source volume whose every open goes through a
  capability on **the shared folder itself** (`openat2(RESOLVE_BENEATH)` via cap-std, the share folder
  opened beneath the volume root first). `..`, absolute and relative symlinks, move and copy destinations
  cannot leave it — also on a `follow-symlinks` volume (shares ignore that opt-out). Symlinks leading out of
  the share are not listed. Deleting a symlink removes the link, never its target. Move, copy and delete
  then work inside shares with no special case (tests: `fp-http/tests/shares.rs`,
  `fp-vfs/src/share_tests.rs`).
- Other volumes mounted below the shared folder are hidden at every depth (upstream blanked them only
  when the share was a volume root; a sub-folder share showed the plain disk folder under a mount point).
  The `hist` folder stays hidden as everywhere.

### 23. Shares are checked on every request
- Expiry: per request (upstream: at the next reload, up to the rescan interval later).
- The owner must still hold, on the source, every permission the share grants — checked per request with
  the owner's config groups as they are now plus the IdP groups recorded at creation (upstream re-checked
  at reload). A share of a share is never valid.
- Creating needs a signed-in user with every granted permission on the source (`.` included), and
  `shr-who` (`a` = admin of the volume). Grantable: `r w m d g .`; `move`/`delete` are allowed again
  (upstream hardcodes them off since 1.20), bounded like the rest.

### 24. Share passwords
- Stored as argon2id PHC hashes (upstream: plaintext under its default `ah-alg none`). Imported shares
  from a server with `ah-alg argon2` keep upstream's `+…` hash and are verified with `ah-salt`, like
  accounts.
- A share password unlocks **that share only**: it is tried first on requests inside the share and is
  then used for nothing else (the caller's session or IdP identity is kept). upstream turned each
  password into a synthetic account `s_<hash>`, so shares with the same password unlocked each other.
  Outside its share it is a wrong password (401, counts towards `ban-pw`).
- Verified passwords are cached under an HMAC of (hash, password) with a per-process key, so clients that
  send `?pw=` with every request do not cost an argon2 run each.
- Keys: `[A-Za-z0-9_-]{1,64}`; when the client sends none, the server draws 16 characters (~94 bits).
  Keys the user chooses can be short and guessable (a public name like `photos` is a choice); a taken key
  still answers "already in use", as upstream.
- `?shares` lists the caller's own shares; every `shr-adm` user sees all (upstream compared the whole
  option string with one name, so a list never worked). Passwords are never shown, only whether there is
  one.

### Known, accepted (shares)
- Finishing an upload into a share (`.PARTIAL` → final name, dedup copies) runs server-side beneath the
  *volume* root, not the share folder: the target folder was checked inside the jail at the handshake,
  and share users cannot create symlinks to redirect it afterwards.
- Dedup may copy content from a file outside the share into it: the uploader already proved knowledge of
  the whole file (every chunk hash), as upstream.
- No share sessions yet: a password share needs the password on each request (`?pw=`, `PW:`, Basic), as
  the Svelte UI already sends. The stock UI's unlock form comes with phase 8.

## Phase 6: thumbnails
Details in [THUMBNAILS.md](THUMBNAILS.md).

### 25. Decoders cannot reach the server or the disk
- Upstream: Pillow/pyvips and ffmpeg run on the server's own paths with the server's privileges;
  a placeholder SVG is the "no thumbnail" answer.
- Risk: a crafted picture, video or PDF exploits a C decoder and runs as the file server; a path
  handed to a tool can be swapped for a symlink between the check and the open.
- Ours: picture formats with a Rust decoder are decoded in-process (memory-safe); the rest go to
  ffmpeg/pdftoppm under bubblewrap (no network, no other processes, read-only `/usr`, all namespaces
  unshared) plus rlimits (3 GiB address space, CPU, no file writes, `no_new_privs`, empty env,
  60 s kill). The tool never gets a path: the file is opened through the VFS and passed as stdin.
  Outputs are read with a 64 MiB cap. Without bwrap (some containers) only the rlimits apply, and
  the startup log says so. SVG is rendered with no access to other files.

### 26. The Euro-Office converter gets a one-shot handout, not a server
- Upstream (copyparty-docker `office_thumb.py`): a second HTTP server per file, and the rendered
  picture fetched from whatever URL the converter answers.
- Ours: one random token per conversion (`/.cpr/th-src/<token>/…`, single use, 180 s, revoked
  when the conversion returns); the request is HS256-signed; the picture is fetched only from the
  converter's own origin (no SSRF) and must be a PNG ≤ 4 MiB; redirects are not followed.

### 27. WebDAV: no XML entities, no unbounded walks, overwrite without a gap
- Upstream: request XML parsed with entity handling limited by the stdlib parser; `Depth: infinity`
  PROPFIND walks the whole tree on one request; MOVE/COPY with `Overwrite` delete the target first,
  then rename (a crash or a failed rename between the two loses the file).
- Risk: entity expansion / external entities; one request pinning the disk on a big pool; data loss.
- Ours: DTDs refused outright, only the five predefined entities, nesting ≤ 32 and ≤ 4096 elements,
  bodies ≤ 128 KiB; `Depth: infinity` PROPFIND refused (`propfind-finite-depth`); the multistatus is
  streamed from the blocking pool; an existing file target is replaced by one `renameat2` (a folder
  target is deleted first, as the RFC requires); replacing needs `d`; `Destination` goes through
  `resolve()` like any path. Locks block other accounts/addresses (423). Details: [WEBDAV.md](WEBDAV.md).
- Tests: `fp-dav` xml tests (billion laughs refused), `fp-http/tests/dav.rs`, `fp-up2k` replace tests.

### 28. Replacing a file never deletes it first
- Upstream: an upload that replaces a file (`?replace`, `replace` in an up2k handshake, bput)
  deletes the old file at the handshake / before the body is read, then writes the new one.
- Risk: a client that disconnects, a short body, a full disk or an abandoned up2k upload loses the
  old file (data loss with no attacker needed; an attacker with `w`+`d` could also use a never-ending
  upload to keep a file deleted).
- Ours (session 003; the port had copied upstream until then): `names::claim` returns
  `Claim { name, replaces }` and leaves an existing file alone; the finished `.PARTIAL` is renamed
  over it in one `rename` (PUT/bput in `store`, up2k in `finish`, dedup copies, empty uploads).
  Cleanup of failed or expired uploads only removes our own empty placeholder, never a file being
  replaced (the flag is persisted with unfinished uploads: index schema v4).
- Test: `fp-up2k` `replace_keeps_the_old_file_until_done` (handshake, partial upload, expiry across
  a restart, an empty file being replaced, empty upload, short and whole PUT bodies).

### 29. WOPI: hashed, unlogged tokens; every editor call re-checked
- Upstream: tokens in memory, keyed in the clear; the access log prints `access_token=` (and `pw=`);
  each call checks the token's user against the path with *write* rights, which the downstream
  patch loosened by AST-editing the check for read-only sessions; PutFile truncates the file in
  place (`open(ap, "wb")`); discovery fetched without `wopi-crt` in the patch's read-only launch.
- Risk: a leaked log or session store opens documents; a failed save destroys the document; a
  revoked share keeps its editor sessions writable until they expire.
- Ours: only SHA-256 of the token is stored (`fileparty-wopi.db`); `access_token` and `pw` are dropped
  from logged queries (`Query::loggable`); every call rebuilds the launching identity and resolves
  the path again (revocation, share deletion, moves take effect at once); read-only sessions are
  refused every write (403); PutFile is an atomic up2k replace; PUT_RELATIVE never overwrites;
  discovery XML without DTD/entities, size-capped, `wopi-crt` honoured; the launch page runs under a
  nonce CSP that only allows framing and posting to the editor's origin. Details: [WOPI.md](WOPI.md).
- Tests: `fp-http/tests/wopi.rs`, `fp-wopi` unit tests, `ctx::tests::secrets_stay_out_of_the_log`.

### 30. The stock UI's pages run under a nonce CSP (markdown cannot carry script)
- Upstream: no CSP; the markdown viewer/editor puts marked's output into `innerHTML` unsanitised,
  so an `.md` file with `<img onerror=…>` or a `javascript:` link runs as whoever views or edits it
  (stored XSS for anyone with write access to a markdown file; the only switch is `nohtml`).
- Ours: every stock page sends `script-src 'nonce-…' 'strict-dynamic' 'wasm-unsafe-eval'` (plus
  `object-src 'none'`, `base-uri 'none'`, `form-action 'self'`, same-origin defaults): inline
  handlers, `javascript:` URLs and `eval` are blocked; upstream's scripts need none of them except two
  `eval`s in `md2.js`, replaced in an overlay by an equivalent decoder (checked equal). No
  `frame-ancestors`, so the homepage's Notes widget can still frame `?edit`.
- Test: `ui/test/stock-smoke.mjs` with a README carrying an `onerror` probe: viewer and editor
  render, the probe never runs, the CSP reports blocking it, no other violation; a save from the
  editor under the CSP lands on disk.

### 31. Password change (`chpw`): hashed store, CSRF guard, the old password dies at once
- Upstream: `chpw.json` holds each changed account's *original config password* in plain text and,
  without `ah-alg`, the new one too.
- Ours (`fp-auth/src/chpw.rs`): the store holds two argon2 hashes per account (the config password
  as written, the new password); written atomically, mode 0600. The original's hash keeps
  upstream's rule: once the admin edits the config password, the change no longer applies.
- A cross-site `POST act=chpw` is refused by the general CSRF guard (§32).
- On success: the bare-password cache is cleared under the overrides' write lock (a login racing the
  change cannot re-cache the old password), every session of the account ends, and the asking
  browser gets a new one. "password is taken" tells that *some* account uses that password, so it
  counts as a failed login for `ban-pw`.
- Off unless `chpw` is set; needs `chpw-db` or `hist` (startup error otherwise).
- Tests: `fp-auth` `chpw_*` (rules, old password + cached login + sessions dead, hashes-only
  store and its mode, survives a reload, reset by a config edit, off = ignored) and
  `fp-http/tests/chpw.rs` (cross-site refused, form reply + cookie, new password signs in).

### 32. CSRF guard on every request but GET/HEAD/OPTIONS (a port regression, fixed)
- Upstream has it (`httpcli._cors`, run before every non-GET/HEAD/OPTIONS handler: Origin must be
  `<proto>://<host>` or in `--acao`, or a `PW:` header present, else 403). **Our port had dropped
  it** (audit finding F1, 2026-11-21) — an earlier note here wrongly said upstream shared the hole.
- Why it is serious on the reference deployment: SameSite cookies keep a foreign page from riding a *session*, but
  nginx adds `Remote-User: admin` to every request from the VPN, cross-site ones included, so a page
  a VPN user opened could upload, move or delete as admin.
- Ours (`fp-http/src/cors.rs`, called once in `dispatch`, before any handler, so no handler can
  forget it): upstream's rules — no Origin = non-browser client → passes, unless `Sec-Fetch-Site:
  cross-…` (stripped Origin) → refused; Origin matching the host (port/trailing slash ignored) or
  listed in `acao` → passes; `PW:` header → passes (needs a preflight we never grant); else 403 with
  upstream's explanatory log line. `Origin: null` is refused. `acao: *` lets nothing through (upstream's
  `*` only shaped response headers); `allow-csrf` is not implemented (warning). PROPFIND is checked
  too, as upstream.
- Tests: `tests/cors.rs` (nine verbs refused from a foreign page with nothing changed on disk,
  stripped-Origin and `null` refused, reads unchecked; own page incl. port/case/trailing slash, TLS
  proxy, `acao`, `PW:`, curl-like all pass) + a unit test; real Chromium: a page on another origin
  auto-submitting `act=mkdir` (even with `?pw=` in the action URL) got 403 and nothing was created;
  `ui/test/stock-smoke.mjs` stays green (form login, editor).

### 33. Connection timeouts: `s-thead` and `s-tbody` (a port regression, fixed)
- Upstream: `--s-thead 120` (request headers must arrive within 120 s) and `--s-tbody 128` (socket
  timeout on bodies). **Our port had neither** (audit F4): `axum::serve` sets no timeouts, so a
  client could hold connections open indefinitely by dribbling headers (slowloris) or stalling a
  body, until file descriptors run out. On the reference deployment nginx's own timeouts sat in front; any direct
  listener had no guard.
- Ours: `fileparty/src/serve.rs` replaces `axum::serve` with a hyper-util accept loop —
  `header_read_timeout(s-thead)`, and `Idle`, a socket wrapper failing a read/write with no progress
  for `s-tbody` (progress in either direction resets it, so slow-but-moving transfers live; `0` =
  never). Accept errors (EMFILE) back off 100 ms instead of spinning. Graceful shutdown as before
  (stop accepting, wait for open connections). `ConnectInfo` is inserted per request as before.
- **`nc`** (default 1024, as upstream): one semaphore for all listeners; the loop waits for a free
  slot *before* accepting, so a full server leaves clients in the kernel backlog. Upstream's
  per-client `loris`/`aclose` are not ported (warning): behind nginx every connection has nginx's
  address, so per-IP policing would only hit the proxy. Real binary, `nc: 2`: two idle sockets
  filled it, a third request waited and got 200 1.5 s later, the moment one closed.
- **Cookie caps** (`Ctx::build`): Cookie headers over 8192 bytes or with more than 50 cookies → 400,
  as upstream's `cookie-cmax`/`cookie-nmax` defaults (fixed values here; unit test `cookie_caps_as_upstream`).
- Tests: `serve::tests::idle_fails_only_without_progress` (paused clock); real binary with 2 s limits:
  slowloris closed at 2.0 s, a stalled PUT closed at 2.0 s and left no file, a reader taking 64 KiB/s
  stayed connected for 6 s, normal downloads unaffected, SIGINT shut down cleanly.

### 34. Bans for probing and scanning: `ban-404/403/422/url`, `ban-pwc` (a port regression, fixed)
- Upstream bans per IP not only for wrong passwords but for too many 404s (only for clients that may
  GET but not list, i.e. could be guessing names), 403s, 422s, hits on scanner URLs (`sus-urls`:
  `.php`, `wp-admin/`…; `ban-url`, the strictest) and password changes (`ban-pwc`); `nonsus-urls`
  (root favicon, robots.txt, `.well-known`) never count for 403/404; repeating the same path does not
  count again; `dont-ban` exempts access levels. All on by default. **Our port had only `ban-pw`**
  (audit F5).
- Ours: `fp-auth/src/bans.rs` — one counter per `Strike` kind with its own window, one shared ban
  per IP (/64 for IPv6), the repeat filter; `fp-http/src/strikes.rs` counts once per request in
  `dispatch` after the handler (every route covered, CSRF rejects included). Retry-later 422s
  (`ApiError::RetryLater`, up2k `Later`) carry a `NoStrike` marker. Same defaults as upstream, so
  the reference deployment behaves as it does under upstream today. `ban-pwc` counts successful changes without a
  detail (keeping the password for the repeat filter would mean holding it in memory).
- Tests: `bans::tests` (per-kind counts, repeats, one ban for all, off) and `tests/bans.rs` (a GET-only
  prober is banned after distinct misses while repeats and nonsus names do not count; readers' 404s
  never count; scanner URLs ban on the second hit; `dont-ban: auth`).

### 35. Dependency advisories (`cargo audit`, 2026-11-21)
- First run (advisory DB 1555 entries, 377 crates) found two:
  - **h2 0.4.15, RUSTSEC-2026-0258** (unbounded empty DATA frames, an HTTP/2 DoS) → `cargo update -p h2`
    → 0.4.20. Lockfile-only change.
  - **libsqlite3-sys 0.30.1, RUSTSEC-2026-0459** (bundled C SQLite, CVE-2026-119375, 6.8 medium) →
    rusqlite 0.32 → **0.43** (libsqlite3-sys 0.40). Only one API change hit us: `progress_handler` now
    takes `&mut self` and returns `Result`. `fp-db/src/search.rs` now **skips a volume** if the
    query deadline cannot be installed, instead of running that search with no deadline (the deadline is the
    slow-query DoS guard).
- Second run: **0 vulnerabilities**; one warning left, **chrono 0.4.45 unmaintained
  (RUSTSEC-2026-0543)**, used directly by fp-db, fp-archive, fp-http and fp-wopi. The user chose to swap it
  for **jiff 0.2** (`default-features = false, features = ["std"]`: UTC only, no tz database). The four call
  sites: zip entry times, the listing's `dt`, WOPI `LastModifiedTime`, and the search date parser. The parser
  is now a hand-parsed grammar `YYYY[-MM[-DD[ HH[:MM[:SS]]]]]` instead of format strings, pinned by
  `query::date_tests` against values from upstream's `calendar.timegm(time.strptime(...))`. Times outside
  jiff's ±9999-year range give an empty `dt` / the epoch / zip's default rather than panicking. The chrono swap
  also dropped iana-time-zone and the windows-* crates from the lockfile.
- Third run: **clean**: 373 crates, no vulnerabilities, no warnings.
- Re-run with `cargo audit -n` (offline, uses the cached DB) or plain `cargo audit` to refresh the DB.
  Note: the session that started this upgrade was killed by RAM pressure after it ran a bare
  `cargo build --workspace` outside `gate.sh`'s memory-capped scope. **Build only through `gate.sh`.**

### 36. A client-IP header from an untrusted peer turns off IP-matched features (`bad_xff`, a port regression, fixed)
- The header is still ignored (the IP is the TCP peer's), but that peer may be a reverse proxy
  missing from `xff-src`, whose clients then all share one IP. Upstream marks this `bad_xff` and
  refuses unpost, withholds the recent-uploads list and shows a note; our port only ignored the
  header, so anonymous clients behind such a proxy could list and unpost each other's uploads
  (audit F6).
- Ours: `fp_auth::client_ip::resolve` returns `ClientIp { ip, source: IpSource }` (`Direct` /
  `Proxied` / `UntrustedForward`); `Authenticated.ip_source` and `Ctx.ip_source` are mandatory
  fields, so no request can lose the information. `Ctx::ip_for_matching()` is `None` when ambiguous
  and is the one way "my uploads" are matched: unpost → 403 *"the delete feature is disabled in server
  config"* (upstream's text); `?ups` lists only a signed-in account's unfinished uploads and no
  finished ones (`noc: 1`; the finished-upload query is never run without an IP, since
  `recent_uploads(None)` means any IP); the control panel shows upstream's note and no anonymous
  unfinished rows. Every such request logs a warning naming `xff-src` (upstream logs it too).
- Test: `tests/write.rs` `untrusted_forwarded_for_disables_ip_matched_features` (same peer with and
  without the header), `client_ip::tests::source_tells_direct_proxied_and_untrusted_apart`.

### 37. Server state is never served, wherever the config puts it (audit F7)
- Only a volume's own hist folder used to be hidden. The global `hist` folder holds
  `fileparty-chpw.json` (argon2 password hashes), `fileparty-shares.db` (share-password hashes) and
  `fileparty-wopi.db`; a config that places it, or another volume's hist, inside some volume's root
  exposed those files to anyone who could read that volume (and the indexer indexed them).
- Now `Volume.state_rels` lists every server-state folder lexically inside the root (all volumes'
  hists and the global hist). `resolve` refuses them as not-found to every identity, `list` hides
  them, the indexer skips them, and `has_volume_below` refuses recursive delete/move of a folder
  holding one. A state folder reachable only through a symlink is not detected; that would need
  a symlink the admin placed in the volume.
- Test: `fp-vfs` `server_state_inside_a_volume_is_never_served`.

### 38. No control characters in any path (audit F8)
- `VPath::parse` is the one entry for every client-named path (URL, `Destination`, `?move=`/`?copy=`,
  JSON delete lists). It refused only NUL; a decoded newline/ESC/CR passed, creating folders with such
  names and writing the raw character into the access log, where a newline forges a log line.
- Now every `char::is_control` (C0, DEL, C1) is `BadName::Control` → 400. Upload file names were
  already refused the same way (up2k `check_name`). Deliberate difference from upstream, which accepts
  them: files already on disk with such names are skipped in listings and walks, never served.
- Tests: `fp-config` `vpath_normalises_and_refuses_control_characters`; `tests/write.rs`
  `control_characters_in_paths_are_refused` (PUT into such folders, a MOVE to such a name).

### 39. A session lives only as long as its credential (audit F9)
- Upstream's cookie is the password itself, so removing an account or changing its password in
  the config ends access at once. Our token sessions (§ sessions) did not notice either; only `chpw`
  revoked them.
- Now each session stores a `CredStamp`: an HMAC-SHA256, keyed with a key kept in the session
  database (session 008; it was per-process before), over the account's secret *as configured*
  (plain passwords are re-hashed with fresh salts at every load, so that hash cannot be used; a
  plain password enters as an argon2id fingerprint with a key-derived salt, so the stamp stored
  next to its key is no fast hash of the password; `$argon2id$`/`+…` secrets enter as their text)
  and its `chpw` override hash. `Authenticator::session_user`
  compares it with the account's current stamp on every lookup — cookie, and a token sent as a
  password — and revokes the token on mismatch. The stamp is keyed, so it is no offline-attackable
  password hash. `login` for a name without an account stores a random stamp that never matches.
- Sessions persist since session 008, with the persisted key: a config password edit ends the
  account's sessions across restarts too (`sessions_survive_a_restart_and_end_on_a_config_password_change`).
- Test: `fp-auth` `sessions_end_when_the_account_changes` (same config reloaded keeps them).

### 40. At most one argon2 per CPU at a time (audit F10)
- argon2 is memory-hard on purpose: 19 MiB per computation with the default parameters (more with
  a large legacy `ah-cost`). A bare wrong password is checked against every account, on tokio's
  blocking pool (up to 512 threads), and the ban counts only after the check, so a burst of
  parallel wrong passwords from one client could run hundreds at once (~10 GB) before being banned.
- `password::HASH_SLOTS`, a counting semaphore sized to `available_parallelism` (1..=16), wraps
  every argon2 verification (accounts, share passwords, chpw's old-password check, legacy `+…`
  hashes) and every hash. Extra requests queue on the blocking pool and memory stays at
  `slots × cost`; throughput is unchanged (argon2 is CPU-bound). While a burst queues, the ban
  counter catches up and the rest are refused before any hashing (`banned` is checked first).
- Test: `password::tests::slots_bound_concurrency`.

### 41. Dedup copies obey the free-space floor (audit F11)
- upstream dedups by symlinking to the existing file, which uses no disk. We copy (`io::copy` →
  `copy_file_range`): a free reflink on btrfs/xfs, but a full copy on ext4. The dedup branch of the
  handshake ran before the `df` check, so after one real upload a client with `w` could send many
  ~1 KB handshakes for the same content under new names, each one a full copy, and fill the disk
  past the volume's `df` without sending the data again.
- `finish::dedup` now calls `names::check_space(folder, size)` before claiming a name, the same rule
  a new upload meets (507, upstream's "server HDD is full" text). On a reflinking filesystem this is
  conservative (a near-full volume refuses a dedup that would have been free), and it matches what a
  real upload would get there.
- Without a `df` flag, nothing bounds either path (as upstream); the amplification only made it
  cheaper. Test: `tests::dedup_obeys_the_free_space_floor`.

### 42. Every HTML and XML type is served as text outside static sites (audit F12)
- The rule (`fp-http/src/file.rs`, since phase 2; never written down here until now): a file whose
  type a browser renders as a script-capable document is served as `text/plain; charset=utf-8`,
  unless its volume is a static site (some rule grants `h`, none grants `w`, so nobody can upload
  there, e.g. `/ui`). Always with `nosniff`. Upstream serves uploaded HTML as `text/html` unless the
  volume has `nohtml`.
- The hole: the check matched `mime.subtype()` against `"svg+xml"`, `"xhtml+xml"`, `"xslt+xml"`, but
  the `mime` crate splits `image/svg+xml` into subtype `svg` and suffix `xml`. So those arms never
  matched, and `.svg`, `.xhtml`/`.xht` and `.xslt` were served as active content. So were every
  other `+xml` type (`.rss`, `.atom`, `.rdf`, `.kml`, `.gpx`, `.mathml`, ~100 in `mime_guess`).
  Browsers render any `…/xml` or `…/…+xml` as an XML document (WHATWG MIME Sniffing, "XML MIME
  type"), and XML runs `<script>` in the XHTML namespace. Anyone with `w` could store a script that
  runs with the session of whoever opens the file. On the reference deployment that includes admin, because nginx
  signs VPN requests in.
- Now `is_active` decides by shape: subtype `html`, `xml` or `xsl`, or any `+xml` suffix. Tests:
  `file::tests::every_html_and_xml_type_is_active` (16 active extensions, 8 inert ones) and the
  integration test `uploaded_html_is_not_active_content` (an `.rss` with an XHTML script).

### 43. WebDAV locks are bounded (audit F13)
- Upstream's WebDAV LOCK is a stub that stores nothing. Ours is a real lock table (`fp-dav`
  `LockTable`, in memory), and it had no bound. Shared locks never conflict, so one client with `w`
  could take any number of them. Each lived up to an hour (`MAX_TIMEOUT`) and kept its `<owner>`
  text, up to the 128 KiB body cap. Every LOCK, write check and PROPFIND lockdiscovery scans the
  table, so the result was memory growth plus a CPU cost on every request.
- Now: at most `MAX_LOCKS_PER_HOLDER` = 256 DAV locks per holder (the account, or the IP when
  anonymous, the same identity used for lock ownership) and `MAX_LOCKS` = 16384 in all. Both answer
  503 "too many WebDAV locks held". `<owner>` longer than `MAX_OWNER` = 4096 bytes is a 400. The
  worst case is ~64 MiB. WOPI locks are one per document and are not counted.
- Tests: `lock::tests::lock_count_is_capped_per_holder`, `xml::tests::long_lock_owners_are_refused`.

### 44. Stored identities are rebuilt against the current config (audit F14)
- Two identities are stored rather than authenticated per request: a share's owner (re-checked on
  every share request: an owner who lost a granted permission orphans the share) and an office editor session (`fileparty-wopi.db`,
  re-checked on every WOPI call, §29). Both were rebuilt as `user: Some(name)` with no check that
  the name is still an account. The WOPI session also used the groups frozen at launch, config
  groups included.
- Effects. A share made by an account later deleted from `[accounts]` kept working wherever a rule
  grants `@acct` (every signed-in user); upstream expands `@acct` to the configured accounts, so its
  share dies. An office session kept a config group the user had since been removed from until the
  token expired (`wopi-ttl`, 30 min), and the session DB outlives restarts.
- Now both go through `Vfs::stored_identity`. A name that is not in `[accounts]` gives `None` (an
  orphaned share is a 404; a WOPI call is a 401), unless an IdP user header is configured. Then any
  name the proxy sends is an account and a stored one cannot be checked; upstream behaves the same.
  Groups the config defines are read from the config now, and stored ones are ignored. Stored
  groups the config does not define came from the IdP header and are kept.
- The reference deployment runs with an IdP header (nginx `Remote-User`), so only the group half applies there.
- Test: `share_tests::stored_identities_follow_the_config` (deleted account orphaned despite `@acct`;
  IdP mode keeps it; a config-group removal takes effect; an IdP-only group is kept).

### 45. ffprobe and ffmpeg open nothing but the file they are given (audit F15)
- The indexer runs ffprobe on every uploaded audio/video file (by name: `mime_guess` says
  `audio/*` or `video/*`). It ran with the server's own privileges: no sandbox, no rlimits, the
  full environment, network access. The thumbnailer's tools were sandboxed (bubblewrap +
  rlimits); the indexer was not, so a memory-safety bug in any ffmpeg demuxer was reachable by
  anyone allowed to upload, in the server process's own user and network position.
- ffmpeg picks the demuxer by **content**, not by name, and some demuxers open further inputs
  named inside the file: DASH (`<MPD`, detected by content alone), HLS, concat. A DASH manifest
  uploaded as `x.mp3` made the indexer's ffprobe open a file **outside the volume** by absolute
  path. Reproduced against ffmpeg 8.1: its codec, sample rate and channel count became tags of
  `x.mp3`, visible to anyone who could read the upload, and the presence of tags at all says
  whether the path exists (an existence oracle over the server's filesystem). Nested URLs
  (`http://…`, so SSRF) were already refused: for a `file` input ffmpeg allows only
  `file,crypto,data` in nested opens. `file` is enough for the above.
- The thumbnailer had the same hole in its fallback: without bubblewrap (inside a container),
  ffmpeg reading `/dev/stdin` could also open outside files through a manifest.
- Now: every ffmpeg/ffprobe run takes its input as `-protocol_whitelist fd -i fd:`
  (`fp_sandbox::FFMPEG_INPUT`). The `fd` protocol reads the stdin descriptor and seeks like a
  file (an MP4 with its index at the end still probes), and the whitelist is inherited by every
  nested open, so a manifest can open nothing at all. This needs no list of dangerous demuxers.
  The sandbox (formerly `fp-thumb/src/sandbox.rs`) is its own crate, `fp-sandbox`, used by both
  the thumbnailer and the indexer (`fp_db::tags::Prober`), so ffprobe in the indexer gets
  bubblewrap when it works here, plus rlimits (3 GiB address space, CPU, no file writes),
  `no_new_privs`, an empty environment and death with the server, always. Each run rewinds its
  input first, because `fd:` shares the descriptor's offset with the server's handle.
- pdftoppm still reads `/dev/stdin`; it opens no nested inputs.
- Upstream runs `ffprobe <path>` with neither confinement (`mtag.py`), so this is stricter than
  upstream.
- Test: `fp-db` `tags_from_a_real_file_when_ffmpeg_is_installed`: a tail-index `.m4a` is still
  tagged, and a DASH manifest named `trap.mp3`, pointing at an `.m4a` outside the volume, gets no
  `ac` tag. The thumbnailer's `video_frame_through_the_sandbox` covers the `fd:` frame grab.

### 46. The index and share databases are created owner-only
- SQLite creates its files 0644 (less the umask). `fileparty-shares.db` holds every share's key in
  plain text (the key is the secret in the share's URL, as upstream stores it), and
  `fileparty-index.db` holds uploader IPs and names. On a host with other local accounts, any of them
  could read both. Upstream's databases get the same default mode.
- `fp_db::open_plain` (used by both) now creates a missing database file empty with mode 0600
  before SQLite opens it. SQLite gives `-wal`/`-shm` the main file's mode, so they follow. Files
  that already exist keep their mode (chmod an old deployment's by hand). `fileparty-wopi.db` stores
  only token hashes and is unchanged. Uploaded files are unaffected (no umask change).
- Test: `fp-db` `databases_are_created_owner_only` (main file, WAL and shm all 0600).

## Planned (later phases)
- State-changing GETs (`?scan`, `?reload`, `?setck`, `?idp=rm`) become POST, or require
  same-origin (phase 9).
- API tokens replace the nginx bypass key (phase 9).
- ~~`nohtml` by default for uploaded HTML served same-origin (phase 2).~~ Done; see §42.

_Updated in session-003 — 2026-11-20 (phase 7 WebDAV: §27; replace-without-delete: §28; WOPI: §29; stock-UI CSP: §30)._

_Updated in session-003 — 2026-11-21 (§31 chpw; §32 CSRF guard restored, correcting the earlier "upstream has the same hole"; §33 timeouts; §34 bans)._

### 47. Folder documents cannot run code in the native UI (session 006)
- Upstream embeds `PREADME.md`/`README.md` (markdown) and `.prologue.html`/`.epilogue.html` (HTML)
  into every listing (`?ls` `readmes`/`logues`). Anyone who may upload into a folder writes them; the
  stock UI renders them in sandboxed iframes (`sb_md`/`sb_lg`) under a nonce CSP (§ above).
- The Svelte apps (`web/` and `ui/`) put markdown into the page with `{@html marked.parse(…)}`:
  `marked` passes raw HTML through, so `<img src=x onerror=…>` in a README ran as the viewer (admin
  included) — dormant in `web/` only because the server never sent readmes until now; **live in `ui/`
  against upstream**. Also the `.md` view in the Lightbox and the Editor preview.
- Ours: one renderer, `src/lib/md.js` (both apps): raw HTML is escaped (shown as text), link/image
  URLs only for http(s)/mailto/relative (control characters stripped before the scheme check, so
  `java\tscript:` is caught). Markdown still looks native, inline. Logues (pure HTML) go into an
  iframe with the volume's `sb_lg` tokens and never `allow-same-origin`: scripts run in an opaque
  origin, cannot read the app, its cookies or the API; the frame reports its height by postMessage,
  accepted only from that frame and only as a number.
- The stock template is always given `sb_lg` (with an empty one it would paste the logues into the
  page as raw HTML).
- Server: a document over 1 MiB is not embedded (it would ride along in every listing).
- Deliberate difference: HTML inside a README is not rendered at all (upstream renders it in the
  sandbox). Use a `.prologue.html` for HTML.
- Tests: `web/test/md-test.mjs` (11 payloads; the same payloads are live through plain `marked`,
  checked), `web/test/ui-smoke.mjs` "folder documents" (real Chromium: PREADME with an `onerror`
  probe and a `javascript:` link, an epilogue trying `parent.document` → nothing ran, the epilogue
  reports it was sandboxed), `crates/fp-http/tests/embeds.rs` (slots, any-case names, `g`-only
  exact names, `no_readme`/`no_logues`, size cap, stock page).

### 48. Audio transcodes write one file, capped by the kernel (session 006)
- **What:** `?th=opus|owa|mp3|…` (crates/fp-thumb/src/acode.rs) needs muxers that seek back
  into their output (WebM cues and duration, an MP3's Xing frame, FLAC's sample count): written
  to a pipe, browsers show no duration and cannot seek. So the transcode does not use the
  stdout-pipe path of §45 but `Sandbox::run_to`: stdout is a regular file the *server* opened
  (a temp file beside the cache entry), ffmpeg names it `-fd 1 fd:`, and `RLIMIT_FSIZE` is
  raised from 0 to the cap (4 GiB) for that run only. A write past the cap fails in the kernel
  and the run is "too large" (tested with `head -c` past a 10 KB cap).
- **What it costs:** under bubblewrap nothing — the only other writable place is the sandbox's
  own tmpfs `/tmp`. With **rlimits only** (bubblewrap unavailable, usual inside a container), a
  tool compromised by a crafted file could write into any file the server user can write, up to
  the cap; with `RLIMIT_FSIZE` 0 it could not (it could still unlink or rename, which FSIZE never
  stopped). Pinned by `fp-sandbox` test `run_still_allows_no_file_writes`, so a later change
  of this trade-off is visible.
- **Closed by §49 where the kernel has Landlock:** without bubblewrap the tool now runs under
  a Landlock ruleset and can create, write, rename, remove or truncate nothing; only the
  descriptor it was handed is writable. The rlimits-only case above remains only on kernels
  without Landlock (< 5.13, or the LSM not enabled).
- **Unchanged:** the input is still only the opened file through `fd:` with `fd` the only
  protocol (§45); the noise source for short CAF files is a lavfi filter, not a protocol; who
  may ask is who may download (`g`); `dthumb` turns it off; the cache key covers the file's path,
  mtime, size and the quality settings.


### 49. Tools under Landlock, and a threat model for a decoder 0day (session 006)
- **The question (the user):** "is ffmpeg correctly isolated in case of a 0day?" Assume a crafted
  upload gives an attacker code execution inside ffmpeg / ffprobe / pdftoppm. What can that code
  do, per sandbox layer?
- **Layers now, strongest that works first** (`Sandbox::probe`, logged at startup):
  1. **bubblewrap + rlimits**: new user/pid/net/ipc/uts/cgroup namespaces, a filesystem of `/usr`
     and the loader's cache (read-only), its own `/proc`, a minimal `/dev`, a private tmpfs
     `/tmp`, all capabilities dropped. **New:** `--unshare-user --disable-userns`, so the tool
     cannot create a nested user namespace. Measured before the fix: `unshare -U true` succeeded
     inside the sandbox. Nested user namespaces are how many kernel local-privilege exploits reach
     their code. Test `bubblewrap_forbids_nested_user_namespaces`.
  2. **Landlock + rlimits** (new; used when bubblewrap cannot run, typically in a container):
     the ruleset is built once (`Landlock::new`) and joined by each child in `pre_exec` after
     `no_new_privs`. Handled and denied: every filesystem write right (create, write, remove,
     rename, truncate, make device/socket/fifo/symlink, ioctl on devices) everywhere; reading
     outside `/usr`, `/lib*`, `/bin`, `/sbin`, `/etc/ld.so.*`, `/dev/{null,zero,urandom}` and
     `/sys/devices/system/cpu`; TCP bind and connect (ABI 4); connecting to named unix sockets
     (ABI 9); signalling and ptracing processes outside the sandbox, abstract unix sockets
     (ABI 6). `/dev/null` alone may be written. This kernel: ABI 10. Tests:
     `landlock_confines_files_signals_and_tcp`, with a control showing the same script without
     Landlock *does* read the secret and signal the parent; `ffmpeg_works_under_landlock`
     (opus through `run_to` plus a PNG through `run`).
  3. **rlimits only**: kernels without Landlock. The tool has the server user's rights except
     writing data (§48). Logged as such.
  - **Every layer:** an empty environment; address-space, CPU, file-size, core and descriptor
    limits; `no_new_privs`; killed with the server and on timeout; **new:** every descriptor
    from 3 up marked close-on-exec (`close_range(CLOSE_RANGE_CLOEXEC)`), so a server socket or
    database handle a library opened without `O_CLOEXEC` never reaches the tool.
- **What a 0day gets, per layer:**
  - *bubblewrap:* the input file (it already had it), CPU and memory up to the limits, the
    output pipe or file. No network, no other files, no other processes.
  - *Landlock:* the same for files, TCP and processes. **Still open:** UDP sockets (Landlock
    has no UDP control yet), so the tool could send the input file out over UDP; and reading
    `/proc/self`-style information of its own. It cannot read the server's config, the
    databases or other volumes.
  - *rlimits only:* the server user's read access (config, password hashes, every volume),
    the network, deleting and renaming files, and on a host with `kernel.yama.ptrace_scope = 0`
    (this machine) attaching to the server process itself. Deploy with bubblewrap or Landlock.
- **The kernel:** a decoder 0day chained with a kernel exploit escapes all three. Since §50 a
  seccomp filter shrinks the kernel surface the tool can reach (it does not remove it).
- **Also not covered:** decoding cost (bounded by the timeout, CPU and memory limits, and the
  two-thread transcode pool), and wrong output (a malicious file can make any thumbnail it
  likes, but it is served as an image or audio with `nosniff`).

### 50. A seccomp filter for the tools (session 006, 2026-11-22)
- **What:** `crates/fp-sandbox/src/seccomp.rs`. Under every layer (bubblewrap, Landlock,
  rlimits only) the tool runs with a classic-BPF seccomp filter. It denies (EPERM) the syscalls
  that kernel privilege exploits usually go through and that a decoder never needs: io_uring,
  `bpf`, `userfaultfd`, `perf_event_open`, the keyrings; namespaces (`unshare`, `setns`, `clone`
  with any `CLONE_NEW*` flag; `clone3`, whose flags a filter cannot read, answers ENOSYS so glibc
  falls back to `clone`); `mount` and the new mount API, `pivot_root`, `chroot`; `ptrace`,
  `process_vm_readv/writev`, `pidfd_getfd`; kernel modules and kexec; `open_by_handle_at`;
  `swapon/off`, `reboot`, `acct`, `quotactl`, `fanotify_init`, `syslog`; on x86-64
  `modify_ldt`, `iopl`, `ioperm`, `uselib` and every x32 syscall; and **every socket**
  (`socket`, `socketpair`), which also closes the UDP gap Landlock leaves (§49). A syscall of
  another architecture kills the process.
- **Why a deny-list, not an allow-list:** ffmpeg's real syscall set depends on its build, its
  libraries (VA-API, OpenCL, Vulkan, fontconfig) and glibc. An allow-list that missed one call
  would break thumbnails on some machine in a way only a user would notice; the deny-list takes
  away the known exploit paths and can never break decoding.
- **How it is applied:** built once before any fork; in `pre_exec` after `no_new_privs`,
  installed with `prctl(PR_SET_SECCOMP)` as the last step before exec (Landlock and rlimits
  only). Under bubblewrap it cannot be installed in bwrap itself (bwrap needs mount and
  namespaces to build the sandbox), so the program goes into a memfd at descriptor 10 and
  `bwrap --seccomp 10` applies it to the tool after setup.
- **A bug found on the way:** the memfd was first written after `RLIMIT_FSIZE` (0 for most runs)
  was set; the write raised SIGXFSZ, every bwrap run died, and the server's probe fell back to
  Landlock with only a changed log line ("sandbox: Landlock … (bubblewrap unavailable)"). The
  memfd is now written before the limits. Test `the_server_probe_picks_bubblewrap_when_it_works`
  catches that kind of silent fallback.
- **Kernels without seccomp** (`Seccomp:` missing from `/proc/self/status`): no filter, the other
  layers as before; the log's sandbox name says "no seccomp in this kernel" instead of
  "seccomp". Docker's default profile allows a process to add its own filter.
- **Tests** (`fp-sandbox`, all three layers, each named in the test output):
  `seccomp_denies_namespaces_and_sockets_under_every_layer` (a UDP socket, a socketpair and
  `unshare -U` refused; threads still work; controls outside the sandbox show the same commands
  succeed; checked to fail with the filter switched off), `ffmpeg_decodes_under_every_layer_with_the_filter`
  (4 threads, PNG out), `every_jump_lands_inside_the_program_and_it_ends_in_allow`. The browser
  smoke (113 checks: thumbnails, transcodes, PDF previews, tags) ran under bubblewrap + seccomp.
- **Still open:** the allowed syscalls themselves (read, mmap, ioctl, …) still reach the kernel;
  a kernel bug in one of those is not covered by anything here.

_Updated in session-006 — 2026-11-21._

_Updated in session-006 — 2026-11-22 (§50 seccomp)._

## Session 008: share links on their own path, hardened (2026-11-28)

The user's requests: "make /share load everything through that path and not / so that we can
simplify the nginx rules, and harden shares"; then "the password was very unstable in the
original copyparty, make sure it works flawless here". The design and the nginx change are in
[REFACTOR-shares-path.md](REFACTOR-shares-path.md); the threat-model side is here.

### 51. Share visitors are anonymous, and management is refused under the share prefix
- Upstream: a request under `/<shr>/` is authenticated like any other. A signed-in user (cookie,
  IdP header from the proxy, Basic) opening a share link is that user inside the share, and the
  same URL space answers the control panel and share management (`/share/x/?h`, `?shares`,
  `?eshare`). That is why the reference deployment's nginx bounced those queries through Authelia with an internal
  `/uri_with_query` location: everything else under `/share/` skips the login.
- Risk: the public `/share/` location is a hole in the login wall. Any management or account
  feature reachable under it (today or added later) is reachable without Authelia; an IdP header
  or cookie riding along makes a share request act as an account; nginx rules that match query
  strings are easy to get wrong (`h` vs `hc`, `eshare` vs a file named `eshare`).
- Ours: `Ctx::realm` is `Realm::Main` or `Realm::Share { key }`, decided from the path before
  authentication. The share realm authenticates through `Authenticator::authenticate_visitor`,
  which takes a `Visit` (no session-cookie field) and reads no IdP header, API token or account
  password. Its `Visitor` becomes an `Identity` with no user, no groups and no token scope, plus
  at most the one share it unlocked. The session cookie is neither read nor set nor cleared there.
  Management is refused by `share_visit::admit`: every query key a handler reads is classified as
  visitor or management (`VISITOR_KEYS` / `MANAGEMENT_KEYS`); the management keys (`h hc shares
  share eshare skey setck cc reset scan stack idp reload dls ups ru smsg wopi access_token all`)
  and the multipart account acts (`login logout chpw`) answer **403 `not available through a
  share link`** (JSON with `Accept: application/json`). A unit test
  (`every_query_key_is_classified`) scans the handlers' sources and fails when a key is in
  neither list, so a new feature cannot slip into shares unnoticed (it caught `access_token`).
- `?ups`/`?ru` are management (lists keyed by IP/account). A visitor's own cancelled upload is
  still cleaned up: the app unposts it by path, and the server still checks it is that client's.
- Tests: `fp-auth tests::share_visitors_are_anonymous`; `fp-http tests/share_visit.rs`
  (`management_is_refused_under_the_share_prefix`, `share_visitors_are_anonymous`).

### 52. Share passwords are throttled per client and per share
- Upstream: only the generic `ban-pw` (per IP: 9 wrong passwords in an hour, banned for a day).
- Risk: a share password is the only secret between the internet and a public link; a botnet
  spreading guesses across addresses never trips a per-IP ban.
- Ours (`fp-auth/src/share_guard.rs`): two fixed windows count wrong share passwords, one per
  client IP (all shares together), one per share key (all clients together). Once either is
  full the request is answered **429 with `Retry-After`** (whole seconds, rounded up) **before
  any password is hashed**: a blocked guess costs no argon2 and teaches nothing, not even
  whether it would have been right. `ban-pw` still counts each wrong one too. Options:
  `shr-pw-ip: N,W` (default `5,10`: 5 misses in 10 minutes) and `shr-pw-key: N,W` (default
  `20,10`); `no` turns one off. In memory: a restart forgets the counts. The per-IP table is
  pruned of finished windows above 1024 entries; the per-key table only holds real password
  shares. A valid unlock cookie (§55) is checked first and never counts, so a visitor who has
  unlocked keeps working while the share is being attacked.
- Trade-off (accepted): an attacker can keep a share's window full and so lock out new visitors
  who have no cookie yet, for as long as they keep guessing. The log says so (`share password
  not checked, too many wrong ones`) and the owner can make a new link.
- Tests: `share_guard::tests::*`, `tests::share_passwords_are_throttled`,
  `share_visit.rs::share_password_cookie_throttle_and_headers`; browser
  `web/test/share-password.mjs` ("too many attempts, try again in N").

### 53. Strict headers on every share answer; active content never runs from the share origin
- Upstream: share answers carry the server's usual headers; a static-site volume (`h`, no `w`)
  serves `.html` as `text/html` through a share too.
- Risk: a share page leaks its URL (the secret) to every third-party link through `Referer`;
  search engines index leaked links; an HTML or SVG file in a share opened directly runs script
  on the server's origin.
- Ours (`share_visit::harden`, applied in `dispatch` to every answer under the prefix, including
  the early 401/429 ones and the `/<shr>/.cpr/ui/` assets): `Referrer-Policy: no-referrer`,
  `X-Robots-Tag: noindex, nofollow`, `X-Content-Type-Options: nosniff`, and
  `Content-Security-Policy: sandbox` on everything but the app's own page and PDFs (browsers
  refuse to show a PDF in a sandboxed document). The app's page gets `spa::SHARE_PAGE_CSP`:
  `default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self' 'unsafe-inline';
  img-src 'self' data: blob:; media-src 'self' blob:; font-src 'self' data:; connect-src
  'self'; worker-src 'self' blob:; frame-src 'self'; object-src 'none'; base-uri 'none';
  form-action 'self'; frame-ancestors 'none'`. Checked in headless Chromium: no violation over
  the whole share flow (PDF viewer worker and wasm, comic reader, audio, uploads). Through a
  share a volume is never a static site (`file::content_type` takes the `Resolved`), so
  HTML/XML/SVG are `text/plain`, and a file a browser would run (HTML, SVG, any XML,
  JavaScript) is `Content-Disposition: attachment` when opened directly (`?txt` shows its text).
- Known limit: a folder's `.prologue.html`/`.epilogue.html` inside a share runs under the page's
  CSP, so its scripts (and the iframe height sizer) do not run there.
- Tests: `share_visit.rs::share_password_cookie_throttle_and_headers`,
  `share_assets_are_served_under_the_prefix`.

### 54. New share keys must be hard to guess; old ones keep working; optional maximum lifetime
- Upstream: any key of `[0-9A-Za-z_-]`, even one character (the stock UI makes 12 random ones,
  but a client may send `a`).
- Risk: the key is the secret of a public link; `photos` or `2026` can be enumerated.
- Ours: `ShareKey::chosen(key, shr-kmin)` at creation only: at least `shr-kmin` characters
  (default 12), at least 6 different characters (half the minimum when `shr-kmin` is lower) and
  not only digits; a 400 says the rule and suggests an empty key (the server's random 16).
  Reading is unchanged (`ShareKey::new`, charset only), so shares imported from upstream's
  `shares.db` (34 on the reference deployment) keep working whatever their length. `.cpr` can never be a key (no
  dots in the charset), which is what lets `/<shr>/.cpr/ui/` exist. `shr-exp-max` (minutes,
  default off, upstream's behaviour) caps new and extended shares: "never" or longer becomes the
  maximum from now.
- Tests: `fp-vfs share_keys_chosen_must_be_strong_but_stored_ones_stay_valid`,
  `share_visit.rs::share_keys_and_lifetimes_at_creation`; browser `web/test/share-ui.mjs`.

### 55. A share password is given once and remembered in a per-share cookie
- Upstream: a share password becomes a synthetic account; browsers keep it in the `cppwd` cookie
  (the password itself, see §3) or in `?pw=` on every URL. Visitors were asked again and again,
  and `?pw=` URLs end up in history, logs and `Referer`.
- Ours (`fp-auth/src/share_unlock.rs`): the app sends the password once in `x-fp-pw`
  (percent-encoded UTF-8: a fetch header cannot carry every character). `?pw=`, `PW:` and Basic
  still work for curl; the access log drops `pw`. A right password is answered with
  `Set-Cookie: fp_s_<key>=v1.<issued>.<HMAC-SHA256>; Path=/<shr>/<key>/; Max-Age=…; HttpOnly;
  SameSite=Lax` (+ `Secure` behind TLS). Path-scoped: it reaches no other share, and two
  unlocked shares coexist. HttpOnly: the app never needs to read it. Lax: it rides along on
  same-site requests and when a visitor opens the link from mail or chat, never on cross-site
  subrequests. Every request inside the share sends it (`<img>`, `<video>`/`<audio>` with
  Range, downloads, zip, a new tab, F5), which is what makes the password stick.
- The value is stateless: an HMAC over the key, the share's **stored password hash** and the
  issue time, keyed by `<hist>/fileparty-share-unlock.key` (32 random bytes, 0600, made on first use,
  inside the never-served state folder). So it survives a restart; it dies when the owner
  changes the password (new hash) or re-creates the share under the same key; a deleted or
  expired share is a 404 before the cookie matters. Lifetime `shr-unlock` (hours, default 7 days), the
  `Max-Age` capped at the share's own expiry. A cookie that no longer matches is cleared
  (`Max-Age=0`) and the app shows the prompt again. Without a global `hist` the key is random per
  process (visitors re-enter the password after a restart; logged at startup).
- Tests: `share_unlock::tests::unlock_cookie_is_bound_to_share_password_and_time`,
  `tests::share_unlock_cookie_flow`, `share_visit.rs`, and `web/test/share-password.mjs`.

_Updated in session-008 — 2026-11-28._
_Updated in session-008 — 2026-11-28._
_Updated in session-008 — 2026-11-28 (login sessions)._

## Session 009: second review (2026-12-04)

Seven parallel reviewers re-read every crate and both Svelte apps. Security-relevant changes:

### 56. API tokens are not account management
- A token is its owner's credential for data, not for the account: `act=chpw` and `act=logout`
  now refuse `Via::Token` (403), like token management already did. Before, a narrowly scoped
  token could set the owner's password and then sign in as them.
- Tests: `tests/tokens.rs::a_token_cannot_change_the_password_or_log_out`.

### 57. Tokens follow live groups and a live account
- Config groups are looked up live (TOKENS.md), but the token's creation-time copies were
  unioned again, so removing an owner from a `[groups]` entry did not revoke its tokens; a
  deleted account's token also kept working. Stored config groups are now dropped, and a
  non-account owner is refused unless IdP headers make any name an account (the
  `Vfs::stored_identity` rule).
- Tests: `tests/tokens.rs::a_token_ends_when_its_account_is_removed`.

### 58. Credential checks queue in async tasks, not in blocking threads
- `password::HASH_SLOTS` bounds argon2, but its waiters are blocking-pool threads: a flood of
  wrong passwords from many /64s could park all 512 and stall every file operation.
  `ctx::AUTH_GATE` (4× the slots) is acquired in async code before `spawn_blocking`; form login
  and chpw take it too. Memory and thread use stay bounded.

### 59. A share visitor's move/copy destination stays in the share
- `?move`/`?copy` and DAV COPY/MOVE resolve the destination with the visitor's identity, which
  outside the share is anonymous. A public drop folder with `w: *` therefore let a share visitor
  publish the share's contents there (or move them out). `Ctx::in_share_scope` refuses any
  destination outside the visited share; `tests/shares.rs::nothing_leaves_the_share` covers it.

### 60. Write-only and file-selection shares
- The `_wo_` rename for `w`-without-`r` folders existed only in the up2k handshake; `PUT`,
  `bput` and `new_md` could create `README.md`/`.prologue.html` and control what readers see.
  All write paths use `upload::stored_name`.
- A file-selection share lists exactly its names; writes now check `View.files`, so a recipient
  cannot create or replace files in the hidden source folder.

### 61. Path amplification and server state
- `with_abs_links` ran a canonicalize plus component walk on every failed open; only cap-std's
  escape refusal (`PermissionDenied`) can be an absolute symlink, so 404s skip it. `VPath` is
  capped at 4096 bytes (`BadName::TooLong`), and `?tree` at 128 levels (recursion + serde_json).
- Custom `shr-db`/`chpw-db` parents are added to the hidden state paths (the defaults already
  live in `hist`).

### 62. Housekeeping and file modes
- `Bans::sweep` and `TokenStore::purge_expired` were never called; they now run in the 10-minute
  housekeeping, so per-/64 ban state and expired token rows stop growing.
- Auth databases are created 0600 with `create_new` before WAL/schema, so `-wal`/`-shm` inherit
  the mode on a fresh install.
- The lifetime/expiry sweeps hold the indexer's busy guard: a scan starting between the disk
  change and its row update could re-insert ghosts.

### 63. Sandboxed tools and log tidies
- Sandboxed tools run in their own process group; on timeout and after exit the group is killed
  (`kill_process_group`), so a forked helper cannot hold the stdout pipe and hang the reader.
- Log tidies are serialized: two SIGHUPs (or SIGHUP during a date rotation) shared `<gz>.tmp`
  and could leave a corrupt `.gz`.

### 64. `accs:` subtraction
- Upstream's `-user`/`-@group` principals were parsed as literal names, silently widening a
  config like `r: *, -@acct`. `AccessRule.deny` removes those perms from the union
  (`Volume::perms`); test `fp-vfs tests::accs_subtraction_narrows_the_union`.

_Updated in session-009 — 2026-12-04._

## Session 014: third review (2026-12-05)

The user: "now please check again the whole security of the program". One reviewer (this
session, no sub-agents) went over what changed since session 009 plus the attack surface the
earlier reviews treated lightly: the web app's client-side state, GET routes with side effects,
framing, and the dependency advisories. Live probes ran against a debug build on :3929.

### 65. Links cannot reconfigure the web app; `setck` cannot touch sessions; the editor cannot be framed
- **`?authportal=` was a stored XSS (web/ and ui/).** The app saved the value from any URL into
  `localStorage` unchecked, and the log-in / log-out buttons did `location.href = <it> + "/?rd=…"`.
  One click on `https://files…/?authportal=javascript:alert(document.domain)//` planted script
  that ran in the app's origin at the next log in or log out — on an IdP-only server the "log in"
  click alone. `https://evil…` made it a phishing portal on the real domain. Now
  `portalOverride()` keeps only http(s) URLs without credentials whose host is this host, its
  parent domain, or a sibling under it (Authelia's `auth.<parent>`; in ui/ also the copyparty
  server's site), checked when stored **and** when read (old builds stored anything).
- **`?server=` switched servers silently.** One link made the app send every request — and the
  sign-in form's password (`?pw=` scheme for cross-origin) — to another server, while the
  address bar showed the real site. The feature stays (the user's decision: `?server=` >
  `VITE_COPYPARTY_SERVER` > same origin), but a *new* server from a link is adopted only after a
  `confirm()` naming it, and only an http(s) address (`cleanServer`); the stored value is
  re-checked when read.
- **`?shr=`** went into links as `"/" + shr + "/" + key`; `\evil.example` made that `/\evil…`,
  which browsers read as `//evil…`. `cleanShr` keeps plain path segments only.
- **`GET /?setck=cppwd=x`** (upstream's client-cookie setter) could overwrite or delete the
  session cookie: a log-out by link, a GET the CSRF guard does not see. `cppwd`/`cppws` are
  refused (400); the 304 workaround cookies work as before.
- **The WOPI launch page** had a strict CSP but no `frame-ancestors`: any site could frame an
  editor holding the visitor's write access and overlay it. Now `frame-ancestors 'self'` plus the
  plain `scheme://host[:port]` entries of `acao` (a standalone UI elsewhere); anything else in
  `acao` is left out, so config text cannot inject CSP syntax.
- **Dependencies:** `cargo audit` found RUSTSEC-2026-0594 (`cookie` 0.18.2, private-cookie nonce
  reuse after fork; the `private` feature is not enabled here, via ureq's cookie store) and
  RUSTSEC-2026-0592 (`url` 2.5.8, stack overflow in `Url::origin()` on nested `blob:` URLs; via
  ureq, the WOPI discovery fetch). Both bumped (`cookie` 0.18.3, `url` 2.5.9). Remaining
  warnings only: `chrono` unmaintained, a yanked `pin-project-lite` 0.2.17. `npm audit
  --omit=dev` in web/: 0.
- Tests: `web/test/portal-test.mjs` (33 checks: hostile link, previously stored values, allowed
  portals, share prefixes, `?server=` confirm), `cache304::tests::setck_rules` (+ `cppwd=x`,
  `cppws=abc`), `wopi::tests::frame_ancestors_takes_plain_origins_only`,
  `tests/wopi.rs` asserts `frame-ancestors 'self'`.

### 66. The office editor's host is gated by fileparty (`wopi-gate`, 2026-12-10)
- Before: the editor's public host was open to anyone; only its own per-file tokens and JWT
  stood between the internet and its pages, APIs and websocket (and any bug in them).
- Now: the reverse proxy asks fileparty (`/.cpr/wopi-gate`) for every request; only a browser
  holding the gate cookie of a live editor session gets through. The key comes from a launch only
  (accounts and share guests alike), lives as long as the session, is stored hashed, travels in a
  form body and a `__Host-` cookie (`Secure; HttpOnly; SameSite=Strict`), never a URL. It opens
  the editor's pages, not a file: file access stays with the access token and the identity check
  on every WOPI call.
- The entry (`/.cpr/wopi-enter`) is cross-origin by design: the key is the check. Its redirect
  target must be a path on the editor's own host (no open redirect); CSP `form-action 'self'`.
- Design and limits: docs/WOPI.md "The editor gate". Tests: `fp-http/tests/wopi.rs`
  `the_editor_gate`, `no_gate_unless_configured`.

### Checked and found sound (2026-12-05)
- Markdown (`md.js`): raw HTML escaped, link/image schemes allow-listed after stripping control
  characters; ANSI and highlight.js output escaped; logues in a sandbox without
  `allow-same-origin` (the filter drops it even if the config lists it); QR/icon `{@html}` are
  generated SVG only.
- Active content (`.svg`, `.html`, `.xhtml`, also inside a zip via `?zget`) is served
  `text/plain` + `nosniff`; a 200 MiB high-ratio zip entry is refused (400).
- Open-redirect and traversal probes (`//evil.com`, `/%2Fevil.com`, `/%5Cevil.com`,
  `%2e%2e`, `..%2f`, under `/.cpr/ui/` too) all 404; `quotep` encodes `\`.
- Admin GETs (`?scan`, `?stack`, `?reload`, `?idp`) need `a` somewhere; `?tail` capped at 64;
  archives skip dotfiles without `.`; `?h&j` shows only the caller's own unfinished uploads.

### Known, accepted (2026-12-05)
- The main app page sends no CSP and no `frame-ancestors`: the homepage's Notes widget frames
  `README.md?edit` from another origin (§30), and logues need inline script in their sandboxed
  `srcdoc` frame, which a parent `script-src 'self'` would inherit and block. On the reference deployment the
  network signs VPN requests in (the user: fine, don't raise again), so a framing allow-list
  (e.g. `'self'` + `acao` + the homepage) would be the next step if wanted.
- Same-origin check ignores ports (as upstream): another service on the same host name but a
  different port counts as same origin for the CSRF guard.
- WOPI without `wopi-api` builds the editor's callback URL from the `Host` header; an attacker
  can only point *their own* session elsewhere. Setting `wopi-api` removes the question.
- `?pw=` in a link signs the browser in as that account (login CSRF; upstream semantics).

_Updated in session-014 — 2026-12-05._

_Updated in session-040 — 2026-12-10: §66 the editor gate._
