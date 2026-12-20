# Login sessions and the sign-in view (session 008)

The user (2026-11-28): *"the password was very unstable in the original copyparty, make sure it
works flawless here"* and *"improve the login UI as well"*. This is about **account** sign-in
(`[accounts]`, e.g. The reference deployment's fallback `admin`), not share passwords (another branch works on those).
Authelia's `Remote-User` path (most of the reference deployment's traffic) is unchanged.

## What was wrong (root causes, all reproduced before fixing)

Probed with the pre-change binary against a throwaway config (`ban-pw: 4,60,2`, accounts
`admin`, `bob`; script kept in the session's scratchpad, results quoted here):

| # | symptom | root cause |
|---|---|---|
| 1 | every restart (deploy, the weekly reboot, a container restart) signed everyone out: `?ls` with the old cookie → **401** | `sessions.rs` kept sessions in a `DashMap` only ("persisted by fp-db in phase 3", never done), and the credential stamp was keyed with a **per-process random key**, so even persisted rows could not have validated |
| 2 | signing in **after** a restart did not stick either | the browser still sends the stale cookie with its sign-in POST; `Ctx::build` decided "clear the cookie", the login handler appended the new session's `Set-Cookie`, and `dispatch` then appended the *clear* after it. Browsers apply them in order: `cppwd=fps_new…`, then `cppwd=x; Max-Age=0` → signed out again. Exactly the post-restart case |
| 3 | the cookie vanished when the browser closed | no `Max-Age`/`Expires`: a session cookie |
| 4 | sign-in form with username + correct password → **403 "wrong password"** | the form joined `uname:pw` and passed it as `?pw=`, which only knew bare passwords (`find_by_password("bob:hunter22")`) |
| 5 | logging out 4 times banned the user (`403` with the right password afterwards) | the web UI's logout was `GET /?pw=x` (upstream's logout link); the server treated `x` as a wrong password → `ban-pw` strike |
| 6 | the web UI's sign-in lasted one tab | the UI stored the password in `sessionStorage` and appended it as `?pw=` to every URL; its `fetch('/?pw=…')` is not a navigation, so no session cookie was ever made. New tab / closed tab = signed out; the password rode in every URL (proxy logs, history) |
| 7 | "log out everywhere" logged out one browser | `act=logout` revoked only the presented session; upstream's `act=logout` is `forget_session` (all of the account's) and the control panel labels it "log out X everywhere" |
| 8 | a browser opening a folder it could not see got a bare text page "sign in required" with no way to sign in | the 401 was answered as text even to navigations; the app (and a form) was only ever reached behind Authelia |
| 9 | (perf) WebDAV / scripts with Basic `user:pw` paid one argon2 (~50 ms, 19 MiB, a global slot) **per request** | `Accounts::verify` had no cache (bare passwords had one) |
| 10 | (memory) sessions were never swept | `Sessions::sweep` existed but nothing called it |
| 11 | the attempt that tripped the ban said "wrong password"; the next one "banned" | `bans.fail` returned the ban but callers ignored it |

## What changed

### Server (fp-auth, fp-http, fp-config)

- **`sessions.rs` rewritten.** Memory (`DashMap`, every request looks one up) **and** SQLite
  `<hist>/fileparty-sessions.db`, opened with the same helper as the tokens DB (`db::open_private`:
  folder 0700, file 0600, WAL, `synchronous=NORMAL`). Table `sessions(digest, user, stamp, created,
  last_used)` + `meta(stamp-key)`. Loaded at start; every change written through. Without `hist`
  (or if the file cannot be opened) sessions are memory-only and a warning says a restart signs
  everyone out.
- **Types:** `SessionToken` (the secret; not `Debug`/`Clone`, only the cookie carries it) vs
  `TokenDigest` (SHA-256; the only thing stored or looked up) — a token cannot be stored by
  mistake. `Issued {token, max_age}`, `Live {user, stamp, refresh}`, `Lifetime {idle, max}`.
  `CookieAction {Keep, Clear, Refresh(max_age)}` replaced `clear_cookie: bool` on
  `Authenticated`. `CookieOut::Set {token, max_age}` in the HTTP layer.
- **Credential stamp stable across restarts.** Keyed with the `stamp-key` stored in the session DB
  (HMAC-SHA256). The configured secret enters it as: `$argon2id$…` / upstream `+…` text (already
  slow hashes), or — for a **plain-text** config password — an argon2id fingerprint with a salt
  derived from the key and the user name (`password::slow_fingerprint`). Why: the key and the
  stamps sit in the same file; a SHA-256 of the plain password would let whoever reads the file
  test guesses at hash speed. Computed once per config snapshot (`base_stamps`); a `chpw` override
  extends it (HMAC over base + override PHC). Editing the password in the config (then reload or
  restart) or `chpw` → stamp differs → the session ends at its next use.
- **Lifetime.** `logout` (upstream, hours, default 8086 h ≈ 337 days) = sliding idle timeout;
  new `logout-max` (hours, default **90 days**, the user's choice in session 008; at most 400 days are honoured, the browsers' cap on `Max-Age`, RFC 6265bis) =
  absolute. Both read from the config snapshot on every lookup, so a reload applies to live
  sessions. `last_used` is written at most once a minute per session.
- **Cookie:** `cppwd` (http) / `cppws` (TLS, `X-Forwarded-Proto: https`; plus `Secure`),
  `Path=/; Max-Age=<min(idle, absolute left)>; HttpOnly; SameSite=Lax`. Re-sent with a fresh
  `Max-Age` when the session slid by a quarter of the idle time (1 min … 1 day), not on every
  request. Names unchanged (wire compat).
- **Bounded:** at most 32 sessions per user (least recently used go first); expired ones swept
  every 10 minutes (the existing housekeeping loop) and dropped when seen.
- **`Ctx::apply_cookie`** (dispatch): the handler's own `Set-Cookie` for the session cookie wins
  over the authentication's decision (fixes #2).
- **One rule for every way in:** `?pw=`, `PW:`, the form's password field: `user:pw` checks exactly
  that account when it exists, else the whole text is a bare password; Basic as before (plus its
  `pw:x` forms); the form with `uname` checks that account. `Authenticator::verify_login` is the
  form's path; `account_by_text` is shared by `?pw=`/`PW:`/form. Bearer tokens unchanged (never a
  session). A refused credential goes through `refuse()`: `ban-pw` strike, and the attempt that
  trips the ban already answers "banned" (#11).
- **`?pw=x`** = upstream's logout link: ends this browser's session, clears the cookie, never a
  wrong password (#5). An IdP identity still applies.
- **`POST act=logout`**: upstream's "everywhere" (all sessions of the account); with
  `scope=device`, this browser only (the app's "log out"). JSON `{ok, msg, sessions}`.
- **`POST act=login`** answers JSON for API callers: `{ok, msg, reason, retryAfter?, acct?}`,
  reason `ok | no-password | wrong-password | banned`; 200 / 400 / 401 / 403 + `Retry-After`. Never a
  ban-403 strike of its own. Any `ApiError::Banned` now carries `Retry-After` and the same JSON
  fields (a banned client is refused before the handler runs).
- **`?h&j`** gains `auth: {via, accounts, idp, persistent}` (`via` = `anonymous|password|session|idp|token`).
- **A browser navigation answered 401** (anonymous, signing in may help) gets the app page,
  status 401 (a cached app: 304 stays 304), so the app shows its sign-in view (#8). Share paths are
  left alone (the share branch owns their prompt).
- `Accounts::verify(user, pw)` caches successes like bare passwords (HMAC key, domain-separated;
  cleared on `chpw`) (#9).

### UI (web/)

- New `web/src/lib/SignIn.svelte`: username (optional — the server also takes upstream's
  password-only accounts) + password, show/hide toggle (`aria-pressed`), Enter submits, busy state
  ("signing in…"), messages: "wrong password" / "wrong username or password", "too many attempts —
  wait 4 min 20 s" (counted down, submit disabled meanwhile), "can't reach the server". Labels,
  `role=alert`, focus rings, `autocomplete=username/current-password` (the browser's password
  manager works; the page stores nothing). Fits 375 px.
- `api.js`: `signIn()` (POST `act=login`, JSON), `authInfo()` (`?h&j` `auth`), `logout()` = POST
  `act=logout scope=device` (no more `?pw=x`). Same-origin, nothing is kept client-side: the
  HttpOnly cookie carries the session. Cross-origin (`?server=`), cookies would be third-party, so
  the old `?pw=` scheme stays there (sessionStorage, this tab).
- `App.svelte`: an Authelia bounce (`GatewayAuthError`) still shows the portal card (no pointless
  password form); a 401 from fileparty shows `SignIn` (with a portal link too when `idp` is set;
  portal only when the server has no accounts). After signing in the same page is re-listed. The
  header's "log in" opens the form (or the portal when there are no accounts); "log out" ends this
  browser's session and stays on the page — only an IdP identity is sent to the portal's logout.
  The control panel's "log out X everywhere" now really is everywhere.
- The share password prompt (`PasswordPrompt.svelte`, `login()` in api.js) is untouched.

## Before / after

- Before: `local` screenshots `before-desktop.png`, `before-phone.png` — a white page saying
  `sign in required`, nothing else.
- After: `after-desktop.png`, `after-phone.png`, `after-*-wrong.png` — the sign-in card.
  (Kept in the session scratchpad; regenerate with any anonymous visit to a non-public folder.)

## Tests

- `fp-auth` (lib): `sessions::tests::{create_lookup_revoke, idle_and_absolute_expiry,
  the_cookie_is_refreshed_as_the_session_slides, at_most_max_per_user_oldest_go_first,
  sessions_survive_a_restart}` (second `Sessions::open` on the same file; token never in the file;
  0600), `tests::sessions_survive_a_restart_and_end_on_a_config_password_change`,
  `tests::sign_in_forms_and_logout` (uname, password-only, `user:pw`, ban on the tripping attempt,
  `?pw=x` ×5 without a strike, log out everywhere).
- `fp-http/tests/login.rs`: cookie attributes (http and `cppws`+`Secure`), restart, config
  password change, stale cookie + sign-in, wrong password / ban JSON + `Retry-After`, logout
  device / `?pw=x` / everywhere (+ after restart), `?h&j` auth, the app on a 401 navigation (and
  304 on a cached reload).
- `web/test/login-test.mjs` (real server, headless Chromium, 27 checks; it starts and restarts the
  server itself): `node test/login-test.mjs <fileparty binary> [port]`.

## Failure modes and what to watch

- **`hist` unset or unwritable** → memory-only sessions (logged at start). The reference deployment sets `hist`.
- **Deleting `fileparty-sessions.db`** signs everyone out (stamp key gone with it). Harmless otherwise.
- **First start after this change**: existing in-memory sessions are gone anyway (they were never
  persisted); people sign in once more. Plain-text accounts cost one extra argon2 per account per
  config load (the stamp fingerprint), a few tens of ms each.
- **Clock jumps**: times are wall-clock seconds; a clock set back cannot make a session younger
  (`last_used` only grows); a big jump forward ends sessions early.
- **DB write errors** are logged and ignored: memory stays authoritative for the process; only the
  change is lost on restart.
- **A password containing `:` whose prefix is an existing user name** is read as `user:password`
  by `?pw=`/`PW:`/the form (as Basic always did). Use the username field instead.
- **`X-Forwarded-Proto`** decides `cppws`/`Secure`; it is not restricted to `xff-src` (only the
  requester's own cookie attributes are affected).

_Updated in session-008 — 2026-11-28._
