# Architecture

The full rationale is in [REFACTOR-port.md](REFACTOR-port.md).
This file holds the shape of the code and the invariants that must survive every change.

## Crates

| crate | role | depends on |
|---|---|---|
| `fp-config` | parse copyparty's config format (`[global]`, `[accounts]`, `[groups]`, `[/vol]`, `% include`); typed globals and volflags; the shared types `VPath`, `UserName`, `GroupName`, `Principal`, `Perms` | — |
| `fp-vfs` | volume tree, request-time permission checks, `resolve()` → `Resolved` (the only file-opening API) | config |
| `fp-auth` | accounts, argon2, sessions, IdP headers, client IP, bans; later API and WOPI tokens | config, vfs (`Identity`) |
| `fp-sandbox` | running ffmpeg/ffprobe/pdftoppm on untrusted files: stdin-only input (`fd:` for ffmpeg tools, no nested opens), bubblewrap when it works, rlimits + empty env always (SECURITY §45) | — |
| `fp-db` | SQLite (bundled, WAL), one `fileparty-index.db` per volume root: schema + migrations, the background indexer (scan + sandboxed ffprobe tags), the search language, folder data for `?ls`, upload rows and unfinished uploads (`uploads.rs`); later shares, importer | config, vfs, sandbox |
| `fp-up2k` | the up2k upload engine (wire formats, registry without a global lock, chunk leases, finish, dedup by copy, unfinished uploads persisted in the index); later rm/mv/cp | vfs, db |
| `fp-thumb` | thumbnails: pure-Rust decoders in-process (`image`, `jxl-oxide`, `resvg`), ffmpeg/pdftoppm in a bwrap + rlimit sandbox fed by stdin, worker pool at nice 10, content-addressed cache, office previews + Euro-Office render (see THUMBNAILS.md) | vfs, sandbox |
| `fp-archive` | streaming zip/tar | vfs |
| `fp-wopi` | WOPI host pieces: discovery (fetch, cache, Euro-Office quirks), persistent sessions + file ids, CheckFileInfo, launch page, PUT_RELATIVE names; handlers in `fp-http/src/wopi.rs`, locks in `fp-dav` | config |
| `fp-dav` | WebDAV | vfs, up2k |
| `fp-http` | axum router, query-param dispatch, JSON API, stock-UI templates | all of the above |
| `fileparty` | binary: wiring, signals (HUP = reload), graceful shutdown | http |

Runtime: one tokio process. No broker, no pickled IPC between workers (upstream's `MpWorker`/`BrokerMp` goes away).

## Invariants

1. **Every filesystem access goes through `fp-vfs::resolve()`.** It canonicalizes, finds the volume that
   actually owns the path and checks permissions there. It returns a `Resolved`, whose methods are the only way to
   open files. They open through `cap-std` beneath the volume root (`openat2(RESOLVE_BENEATH)` on Linux), so
   `..` and symlinks cannot leave the volume. The only opt-out is the volume flag `follow-symlinks`. See
   [SECURITY.md](SECURITY.md) §1.
2. **Indexing never takes a lock that uploads need.** Uploads lock one job (one wark) at a time; the indexer
   locks nothing shared and writes in short WAL transactions. A test enforces handshake latency < 1 s
   during a full rescan.
3. **Config is an immutable snapshot** (`ArcSwap`). A reload builds a new snapshot and swaps it in; requests
   in flight keep the old one.
4. **Errors are typed** (`ApiError` → status + body). API calls never get a redirect; they get JSON when
   `Accept: application/json` or `?j` is set.
5. **Shares are VFS nodes** (`Node::Share`), so recursive operations run in share space and are checked
   against the share's own permissions.
6. **Wire compatibility is kept where external clients depend on it** (stock UI, atlas, bd-archive, `ship.sh`,
   the Notes widget, Euro-Office); see [API-COMPAT.md](API-COMPAT.md). Our own Svelte UI is changed to match
   fixed quirks instead.

## Phase 0 state
Only the skeleton exists: empty library crates and a binary serving `GET /.cpr/health` on 127.0.0.1:3923.


## Phase 1 design notes (fp-config / fp-vfs / fp-auth)
- **Principals stay principals.** `accs:` rules keep `Everyone` / `AnyUser` (`@acct`) / `User` / `Group`. A
  volume's permissions for a request are the union of the rules matching the `Identity` (user + config groups +
  IdP groups), computed per request. Upstream expands groups into per-user sets at load time and re-parses the
  config for every new IdP user; we never re-parse at login.
- **Perms is a closed bitflags set.** `Perms::parse` applies the implications once (`r`, `h` and `G` grant `g`;
  `A` = everything except `h` and `G`), so checks are plain `contains`.
- **Volflags are a typed fold.** Each flag parses into a `VolFlag` variant. A volume's effective `VolFlags` is
  `default → [global] defaults → its flags:`, applied in order. Unknown flags are startup warnings.
- **The auth state outlives a snapshot.** Sessions and bans live in `AuthState` (an `Arc` shared across
  reloads). `Authenticator` (accounts, groups, IdP and proxy config) is part of the snapshot.
- **`authenticate` is blocking** (argon2 on cache misses); the HTTP layer calls it from `spawn_blocking`.
- **Crates over hand-written code** (the user, 2026-11-20): `cap-std` for containment, `bitflags`, `ipnet`,
  `argon2`, `subtle`, `hmac`/`sha2`, `dashmap`, `regex`, `clap`. Hand-written only where no crate exists:
  the copyparty config format and, later, the up2k wire protocol.

_Updated in session-003 — 2026-11-20 (fp-wopi row)._

_Updated in session-004 — 2026-11-21 (fp-sandbox row, audit F15)._
