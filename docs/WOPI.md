# WOPI: office editing with Euro-Office (phase 7, second half)

fileparty is the WOPI *host*: the file stays on our disk, our permissions decide who may open
and save it; Euro-Office (an OnlyOffice fork, `office.example.org`) is the *editor*. This replaces
upstream's Collabora-oriented WOPI plus the downstream `wopi_patch.py` (copyparty-docker), which
AST-patched upstream at every image build.

## Flow
1. The UI opens `<dir>/?wopi=<name>` (in a frame, `OfficeFrame.svelte`). We resolve the file for the
   browser's identity, decide edit or view, fetch the editor's discovery, create a **session**, and
   answer a small page that POSTs the access token into a full-window frame on the editor
   (`access_token` + `access_token_ttl`, as upstream's `wopi.html`).
2. The editor calls back at `<wopi-api>/wopi/files/<id>?access_token=…` (the reference deployment:
   `http://copyparty:3923`, over the service network): CheckFileInfo, GetFile, locks, PutFile,
   PUT_RELATIVE.

## Decisions (the user, 2026-11-20)
- **Sessions persist** in `<hist>/fileparty-wopi.db`: an editor that is open while fileparty restarts
  or is redeployed can still save. (Upstream: in memory, so the next save fails.) Without `hist` they
  are in memory and the startup log says so.
- **WOPI locks are advertised** (`SupportsLocks`) and live in the **WebDAV lock table**: a document
  open in the editor cannot be overwritten over WebDAV (Dolphin, rclone get 423, even the same
  account's), and a WebDAV lock of another account makes the editor's lock and save fail (409).
- Testing: a fake editor in `crates/fp-http/tests/wopi.rs` now; the real editor on the staging server
  (phase 10).

## Sessions (`crates/fp-wopi/src/sessions.rs`)
- Token: 18 random bytes, 24 url-safe base64 characters (upstream's size). **Only its SHA-256 is
  stored**; the database alone opens nothing. Tokens never reach the access log (SECURITY §29).
- A session records the identity that opened the file (account, config + IdP groups, an unlocked
  share) and the path it was opened through. **Every editor call re-resolves that path with that
  identity**: revoking a permission, deleting the share, moving or deleting the file ends the
  session's reach at once (upstream checks the token's user against the vpath too; the patch
  bypassed it for read-only sessions with an AST edit).
- Lifetime `wopi-ttl` (default 1800 s). Expired rows are pruned on every new session; at most
  20 000 live sessions (upstream: 9000 in memory).
- No reuse of a live session per (path, user) as upstream does: tokens are stored hashed, so they
  cannot be handed out twice. The **file id** is what ties editors together, and it is the same for
  every session of a file.

## File ids
`base64url(sha512(real path on disk + salt)[:15])` — from the *real* path (`Resolved::disk_path`,
canonicalised), so the folder view and every share link of one file are **one editor document**
(downstream fix for 4 share links overwriting each other, 2026-09-27). The salt is `wopi-salt` or a
random one kept in the database, so ids survive restarts. A call whose file no longer has the
session's id (something else now at that path) is 404.

## Edit or view
Saving needs `r`+`w` (`wopi-wdel`: also `d`), like upstream. A reader without them gets a read-only
session: the discovery's `view` action (falling back to the `edit` URL; CheckFileInfo says
`ReadOnly`), and PutFile / PUT_RELATIVE / LOCK answer 403 (verified for the downstream patch
2026-09-25, kept). `wopi-accs` limits who may open the editor at all (anonymous is `*`).

## Discovery (`crates/fp-wopi/src/discovery.rs`)
- `<wopi-url>/hosting/discovery`, per Host via `wopi-urls H=U`; cached 5 min, a copy up to 1 h old
  is used when the editor cannot be reached; body ≤ 4 MiB, 15 s timeout.
- Euro-Office quirks (from `wopi_patch.py`): a `convert` action is used as the edit URL for
  extensions without `edit` (doc, xls, ppt…); all `<…>` placeholders are stripped.
- XML: no DTD, only the predefined entities, ≤ 50 000 elements.
- TLS: `wopi-crt` unset = public CAs (Mozilla's roots, built in); a path = trust that CA file;
  `no` = no check (warned at startup). `wopi-crt-icn` is not implemented (warning): the name is
  always checked. The downstream read-only launch ignored `wopi-crt`; ours never does.

## The editor's calls (`crates/fp-http/src/wopi.rs`)
| call | ours |
|---|---|
| `GET /wopi/files/<id>` CheckFileInfo | name, size, owner/user, `Version` (mtime ns + size), `LastModifiedTime`, `UserCanWrite`/`ReadOnly`, `UserCanNotWriteRelative` = !write, `SupportsLocks`/`GetLock`/`ExtendedLockLength`/`Update`, no rename, `HostEditUrl` (the browser origin of the launch + `?wopi=`) |
| `GET …/contents` GetFile | the file, through the normal file handler (range, etag), `X-WOPI-ItemVersion` |
| `POST …/contents` PutFile | needs write; lock rules below; written through up2k's `store` with replace: a `.PARTIAL` renamed over the file in one step, indexed (upstream: `open(ap, "wb")` truncates in place — a failed save destroyed the document; no reindex); Collabora's `X-COOL-WOPI-Timestamp` guard kept |
| `POST <id>` `X-WOPI-Override: LOCK` (+`X-WOPI-OldLock`), `GET_LOCK`, `REFRESH_LOCK`, `UNLOCK` | MS-WOPI semantics; 409 + `X-WOPI-Lock: <current>` on a mismatch; lock id ≤ 1024 chars; 30 min without refresh |
| `POST <id>` `PUT_RELATIVE` | needs write on the folder (checked for the session's identity); target from `X-WOPI-SuggestedTarget` or `X-WOPI-RelativeTarget` (exactly one; UTF-7 decoded; last path segment only; `.docx` alone = original stem + that extension); **never overwrites**: `name (1).ext`, `(2)`… and the write itself refuses an existing file; reply `{Name, Url (new session), HostEditUrl}` |
| other overrides (`RENAME_FILE`, `DELETE`, `PUT_USER_INFO`, …) | 501 |

Status codes: no/unknown/expired token or a token for another file → 401; access revoked → 401;
file gone → 404; read-only session writing → 403.

### Lock rules for saving (`LockTable::wopi_may_write`)
- PutFile with `X-WOPI-Lock` = the lock on the file → saved.
- With a lock id but **no lock at all** on the file → the lock is taken again and the save goes
  through. Locks are in memory and sessions survive a restart; refusing would make every open
  document unsavable after a deploy. (Strict MS-WOPI says 409 unless the file is empty.)
- Without a lock id while a WOPI lock is on the file, or a different id → 409 with the current id.
- Another account's WebDAV lock → 409 (`X-WOPI-Lock` empty). The editor's own account's WebDAV lock
  does not block it (the DAV "holder" policy).
- WOPI locks are invisible in WebDAV `lockdiscovery` (their id is the editor's secret) and cannot be
  refreshed or released over WebDAV.

## The launch page
Same markup as upstream's `wopi.html`, built in `fp_wopi::launch_page` (everything HTML-escaped),
served with `Cache-Control: no-store`, `Referrer-Policy: no-referrer` and
`Content-Security-Policy: default-src 'none'; script-src 'nonce-…'; style-src 'unsafe-inline';
frame-src <editor origin>; form-action <editor origin>; base-uri 'none'`.

## Differences from upstream and the downstream patch, in one list
- Sessions persistent, tokens hashed, not logged.
- Identity re-checked on every call (also for read-only sessions, which the patch exempted from the
  write check by AST-editing upstream's token check).
- File id from the real path for every session, including PUT_RELATIVE's new file (the patch hashed
  the new vpath there).
- PutFile atomic and indexed; PUT_RELATIVE written through up2k (indexed, `O_EXCL`-equivalent).
- WOPI locks, shared with WebDAV.
- Discovery cached, hardened XML, `wopi-crt` honoured everywhere.
- `/wopi/files/` is a route of its own while `wopi` is on (upstream: requires `rw` on whatever the
  vpath `wopi` resolves to, e.g. the root volume).
- Not ported: Collabora's `editnew` redirect after `new_md`-style creation (`WOPI_NEW`, upstream
  `httpcli.py:~3887`); `wopi-crt-icn`.

## Tests
- `fp-wopi`: discovery parsing (Euro-Office shape, hostile XML), frame URLs, UTF-7, target names,
  sessions (reopen = restart, expiry, hashed at rest, salt), CheckFileInfo JSON, launch page escaping.
- `fp-dav`: `wopi_locks` (lock/relock/refresh/unlock, DAV interplay, re-take after restart).
- `fp-http/tests/wopi.rs` (fake editor): launch + CSP; CheckFileInfo/GetFile; LOCK vs WebDAV PUT
  (423); PutFile with/without the lock id; **restart** (a second server over the same database: the
  token still works, the save re-takes the lock); bad/foreign tokens; 501; file deleted → 404;
  read-only view (403 on every write); one file id for two users; convert → PUT_RELATIVE beside the
  original, numbering, UTF-7, `..` refused; `wopi-accs`; unknown extension. A mutation check (lock
  check disabled) makes the suite fail.
- Real binary (2026-11-20): launch, CheckFileInfo, PutFile, and the same token after a restart
  against a throwaway discovery server.

_Updated in session-003 — 2026-11-20._
