# API tokens (phase 9)

Long-lived credentials for scripts and apps (ship.sh, atlas, bd-archive, a WebDAV client), so
they never hold a user's password. Code: `crates/fp-auth/src/tokens.rs` (store, checks),
`crates/fp-http/src/tokens.rs` (HTTP), `fp_vfs::Scope` (the limits), the apps'
`lib/TokensTab.svelte`. Declared tokens for automation: [AUTOMATION.md](AUTOMATION.md).

## What a token is
- **It belongs to a user.** A token acts as its owner, never with more than the owner may do
  *now*: its permissions are the owner's ∩ the token's (`r`, `rw`, `rwmd`, `w`, …), and if
  folders are given, only at or below them (anything else is "not found"). An owner who loses
  a permission loses it for their tokens too.
- Text: `fpt_<12 hex id>_<secret>` (256 random bits, base64url). Only SHA-256 of the secret is
  stored (`<hist>/fileparty-tokens.db`, mode 0600; a full-entropy secret needs no slow hash). The text
  is shown once, at creation.
- Optional expiry (30 / 90 / 365 days in the UI, any up to 10 years in the API); revocable.
  `last_used` is kept (written at most once a minute).
- The owner's IdP groups are stored with the token at creation: a token request comes from
  outside Authelia, with no `Remote-Groups` header to read them from. Config groups are looked
  up live (stored copies of them are ignored), and if the owner is no longer an account the
  token is refused.
- **Behind an IdP: `idp-users`.** With IdP headers any name is an account, so the check above
  cannot tell that someone was removed from the IdP. Set `idp-users: <file>` (JSON map
  `{user: {groups: [...], disabled: bool}}`, e.g. Authelia's users without hashes): a token then
  works only while its owner is listed and enabled, and their IdP groups are read from the list
  at use (not frozen at creation). The file is re-read when it changes; unreadable = every token
  refused (security review 2026-12-09, finding 5).
- **A token is for data, not account management.** `act=chpw` (set a new password) and
  `act=logout` (end the owner's sessions) refuse a `Bearer`/token credential, like managing
  tokens itself. `?pw=`/Basic are the only ways to present it.

## Presenting one
`Authorization: Bearer fpt_…` (preferred), or as a password wherever one is accepted: `PW:`,
`?pw=`, Basic auth with any user name and the token as password (`token:fpt_…`, for WebDAV
clients that only do Basic). **One credential per request:** if any of these carries a token, every one
that carries anything must carry that same token, or the request is refused (a token in `PW:`
plus a password in `?pw=` was a password login past the gate; finding 4). A wrong, expired or revoked token is a wrong password: 401, and it
counts towards `ban-pw`, also when an IdP header is present. A token request never gets a
session cookie.

## The nginx gate (`GET /.cpr/auth`)
nginx asks fileparty before letting a token request past Authelia (`auth_request`). The gate
reads the original query from `X-Original-URI` (a subrequest has none), so `?pw=fpt_…` is checked
as the app will see it. 204 (with
`X-Cpr-User: <owner>`) when the request carries a valid token, 401 otherwise — a password or a
session is not a token. The real request is then checked again by fileparty; nothing trusts
a header because a token was present. nginx holds no secret at all. The nginx side is in
[AUTOMATION.md](AUTOMATION.md#nginx).

## Managing them
- UI: control panel → **tokens**: name, access, folders, expiry → the token, once, with a copy
  button and a curl example; the list (admins: "everyone's"); revoke. Config tokens show "from
  config" and are changed in the config.
- API (signed-in users; **not with a token**, so a leaked token cannot mint more; POST/DELETE
  pass the same cross-site check as every write):
  - `GET /.cpr/tokens` → `{tokens:[{id, owner, name, perms, paths, created, expires,
    last_used, from_config}], admin}`; `?all` = everyone's (admins).
  - `POST /.cpr/tokens` JSON `{name, perms, paths?, days?}` → 201 `{token, info}`.
  - `DELETE /.cpr/tokens/<id>` → 204 (own; admins: any).
- At most 100 per user. Without a global `hist` there is no database: tokens can only be declared
  in the config.

## Tests
`fp-auth` tokens (2), `fp-http/tests/tokens.rs` (3: narrowing, every way of presenting, the
gate, no minting with a token, revoke, bad requests, CSRF, generated secret files), the web
smoke's token steps (make in the tab → Bearer reads a file → gate 204 → revoke → 401).

_Updated in session-007 — 2026-11-22._
