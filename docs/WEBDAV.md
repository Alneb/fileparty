# WebDAV (phase 7, first half)

WebDAV class 1 and 2 (RFC 4918) on the same URL space as the HTTP API. Hand-written on quick-xml (the
user's choice, 2026-11-20: no `dav-server` crate), so that every operation goes through `resolve()`
and up2k exactly like the plain API: permissions, shares, symlink containment, the index and
`.PARTIAL` handling are the same code, not a second implementation.

## Where the code is
| piece | file |
|---|---|
| request bodies (PROPFIND/PROPPATCH/LOCK) → small namespace-resolved tree; no DTDs | `crates/fp-dav/src/xml.rs` |
| response bodies: streamed multistatus, PROPPATCH refusal, lockdiscovery, 423 bodies | `crates/fp-dav/src/ms.rs` |
| the in-memory lock table, `If:` token parsing, `Timeout:`/`Depth:` headers | `crates/fp-dav/src/lock.rs` |
| handlers (PROPFIND, PROPPATCH, MKCOL, COPY, MOVE, LOCK, UNLOCK, OPTIONS, DELETE) + PUT policy | `crates/fp-http/src/dav.rs` |
| method dispatch | `crates/fp-http/src/dispatch.rs` |
| replace-in-place for MOVE/COPY (`Existing::Replace`) | `crates/fp-up2k/src/fsops.rs` |
| volume flags `daw`, `davauth` | `crates/fp-config/src/volflags.rs` |

GET/HEAD are the ordinary file handlers; PUT is `write::put`, which asks `dav::put_policy` about
locks and replacing.

## Behaviour
- **PROPFIND**: Depth 0 and 1. `Depth: infinity` is refused with the RFC's
  `propfind-finite-depth` precondition (upstream allows it, which walks a whole pool on one request).
  The multistatus is built on the blocking pool and streamed in pieces, so a huge folder stays
  bounded in memory and the request stops when the client leaves. Mounted volumes below a folder are
  listed only when the caller can see them (as in `?ls`). RFC 4331 quota properties are answered when
  asked for by name, not in `allprop`.
- **PROPPATCH**: every property is refused with 403 in a multistatus. We keep no dead properties
  and live ones are computed; upstream does the same and clients carry on.
- **MKCOL**: needs `w`; a body is refused (415); an existing target is 405, a missing parent 409.
- **DELETE**: needs `d`; a folder goes with everything in it; locks below are checked.
- **COPY/MOVE**: `Destination` may be an absolute URL with any scheme/host (Dolphin sends
  `webdav://host/…`) or an absolute path. Same source and destination → 403 (RFC 9.8.5).
  `Overwrite: T` (the default) on an existing file **renames the new file over it in one step**
  (readers see the old or the new file, never neither); upstream deletes the target first and then
  renames. A folder target is deleted first, as RFC 4918 9.9.3 requires. `Overwrite: F` → 412.
  Replacing needs `d` on the target. Locks on the source (MOVE) and the target are checked.
- **PUT onto an existing file** (the user's decision): it is *replaced* (atomically, needs `d`) when
  - the volume has `daw`, or
  - the PUT carries a lock token we issued for that file, or
  - it carries `X-OC-Mtime` (rclone's owncloud mode; the mtime is then applied).

  Otherwise upstream's keep-renaming applies (`name-1.ext`), because atlas relies on it.
  "Atomically" means: the body goes to a `.PARTIAL` and is renamed over the old file only when
  complete; a failed or abandoned upload leaves the old file untouched. (Until session 003 the old
  file was deleted *before* the body arrived — upstream's behaviour too — see SECURITY.md §28.)
- **LOCK/UNLOCK**: exclusive and shared write locks, Depth 0 or infinity, refresh with an empty
  body, at most one hour (also the default); `Timeout: Infinite` gets an hour.
- **OPTIONS**: `DAV: 1, 2`, `MS-Author-Via: DAV`, and the method list.

## Locks
Keyed by *filesystem* location (volume root + path inside it), so a share and its source volume see
the same locks. A lock blocks writes by *other* holders (another account, or for anonymous callers
another address) with 423 unless they submit the token in `If:`; the holder's own writes pass even
when the client forgets the header, which several clients do. Locks are held in memory and do not
survive a restart (RFC 4918 allows that). They are dropped when the resource is deleted or moved
away (locks do not move with the resource, RFC 7.2).

## Authentication: `davauth`
Most WebDAV clients (KDE kio, davfs2, Windows) send credentials only after a 401. On a volume
anonymous users may read, an anonymous PROPFIND is answered anonymously, so the client never logs
in and never sees the account's private volumes or gets write access. Set the volume flag
`davauth` to answer anonymous WebDAV requests (PROPFIND, PROPPATCH, LOCK, …) with a 401 challenge;
browsers' plain GETs stay anonymous. Seen with kio on 2026-11-20: without `davauth` on `/`, the root
listing omitted `priv/`; with it, kio signed in and listed it.

## Security
- XML: DTDs refused outright (no entity definitions → no billion laughs, no external entities); only
  the five predefined entities and character references; nesting capped; request bodies capped
  (SECURITY.md §27).
- Every path, including `Destination`, goes through `resolve()`; there is no WebDAV-specific path
  handling to get wrong.

## Client tests (2026-11-20, debug build, scratch volume)
- **rclone** (`vendor=other`): recursive list (including a volume mounted below `/`), `copy` of a tree
  (30 MB file, a name with `# ? % ñ`), `check --download` (0 differences), `mkdir`, `moveto`,
  `copyto`, overwrite via `copyto`, folder `move`, `deletefile`, `purge`, the authenticated `/priv`
  volume. Anonymous write → 401, nothing written.
- **rclone `vendor=owncloud`**: `X-OC-Mtime` sets the mtime (2020-01-02 03:04:05 kept).
- **rclone mount** (FUSE, `--vfs-cache-mode writes`): ls, cat, a 5 MB read and a 30 MB write
  compared byte for byte, mkdir, mv into a folder, append, rmdir.
- **KDE kio** (`kioclient`, what Dolphin uses): ls, cat, copy up, mkdir, move, copy server-side,
  `copy --overwrite`, stat, remove, the authenticated volume; `davauth` behaviour above.
- No WARN/ERROR in the server log during any of these.
- **Not yet tested:** davfs2 (not installed; installing it and mounting needs root), GNOME gvfs,
  Windows/macOS (out of scope, Linux only), lock contention between two real clients (covered by
  `crates/fp-http/tests/dav.rs::locks_and_put_policy`).

## Tests
- `crates/fp-dav` unit tests: XML parsing (DTD refusal, namespaces), `If:` parsing, the lock table.
- `crates/fp-http/tests/dav.rs`: OPTIONS/PROPFIND, MKCOL/MOVE/COPY/DELETE, locks and the PUT policy,
  the 401 challenge.
- `crates/fp-up2k/src/tests.rs`: replace-in-place MOVE/COPY.

_Updated in session-003 — 2026-11-20._
