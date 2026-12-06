# Shares on their own path (session 008)

## What the user asked
- "make /share load everything through that path and not / so that we can simplify the nginx
  rules, and harden shares" (2026-11-28).
- Then: "the password was very unstable in the original copyparty, make sure it works flawless
  here", and "make sure the Shares UI also works properly".

Decisions the user made up front: a share visitor's browser needs **nothing** outside `/share/`;
management under `/share/` is **refused**, not routed; four hardening items (anonymous-only, a
password brute-force limit, strict headers, key and expiry rules); an nginx draft for
the deployment's config repo, committed but not deployed.

## Before
- The app's page at `/share/<key>/…` loaded its assets from `/.cpr/ui/assets/…` (vite base
  absolute `/.cpr/ui/`). On the reference deployment that needed a public nginx regex for `/.cpr/*.css|js` next to
  the public `/share/` location; everything else sat behind Authelia.
- The same URL space answered management under the share prefix (`/share/x/?h`, `?shares`,
  `?eshare`), so nginx matched query strings (`$args ~ "(eshare|(^|&)(h|rd)(=|&|$))"`) and
  bounced those through an internal `/uri_with_query` location with Authelia on.
- A request under `/share/` authenticated like any other: a signed-in user's cookie or the
  proxy's `Remote-User` made them that user inside the share.
- The share password was kept by the app in `sessionStorage` and appended as `?pw=` to every
  URL: tabs lost it, `<video>` and downloads carried it in the URL, logs and history kept it.

## After
```
browser ── /share/<key>/…            the app's page (index.html, base /share/.cpr/ui)
        ── /share/.cpr/ui/assets/…   the same immutable files as /.cpr/ui/assets/…
        ── /share/<key>/…?ls|th|dl|zip|zls|zget|srch, PUT/POST uploads   (cookie fp_s_<key>)
nginx  ── location /share/ { proxy_pass fileparty; }   no Authelia, no query matching
        ── location /       { Authelia; proxy_pass fileparty; }   management, accounts
```

### The asset prefix (why a relative build plus one placeholder)
Options considered:
1. **Server rewrites `/.cpr/ui/` in the built files** for share pages. Works for index.html, but
   the JS chunks also hold absolute `/.cpr/ui/…` strings (vite's preload helper, worker and wasm
  URLs, CSS `url()`): every asset would need rewriting per prefix, and they would no longer be
  byte-identical (cache, ETag, `immutable`).
2. **A runtime base** (`window.__base` + vite `renderBuiltUrl`): works, but needs an inline
   script in the page (CSP `'unsafe-inline'` or a nonce) and vite-internals glue.
3. **Chosen: a relative build (`base: "./"`)**: every chunk, stylesheet, worker and wasm file
   finds its neighbours relative to its own URL (`import.meta.url`), wherever it is served from.
   Only `index.html` cannot be relative (it is served at every folder depth), so a tiny vite
   plugin (`web/vite.config.js`, `fp-asset-prefix`) writes `%FP_UI%/assets/…` into it and the
   build fails if that tag is ever missing. `spa::page(req, head, base)` fills in `/.cpr/ui` or
   `/<shr>/.cpr/ui` per request (ETag per base). The asset files are the same bytes under both
   prefixes, immutable-cached. `npm run dev` keeps the old absolute base (dev only).

`/<shr>/.cpr/ui/<file>` is answered at the very top of `dispatch` (`share_visit::asset`), before
any authentication: these are the public app files. `.cpr` can never be a share key (keys are
`[0-9A-Za-z_-]`), so the path cannot collide with a share.

Verified in headless Chromium (`web/test/share-password.mjs`): a whole share visit (prompt,
listing, subfolders, PDF viewer with its worker and wasm, comic reader, audio, uploads, search
path) made **0 requests outside `/share/`** (160 requests).

### The request realm (types, not conventions)
`fp_http::ctx::Realm` is `Main` or `Share { key }`, decided from the path before
authentication:
- `Main` → `Authenticator::authenticate(Presented)` (accounts, sessions, IdP, tokens), as before.
- `Share` → `Authenticator::authenticate_visitor(Visit)`. `Visit` has no session-cookie field;
  the function reads no IdP header, token or account password. Its `Visitor` turns into an
  `Identity` only through `Visitor::identity()`, which has no user, groups or scope. So no code
  path can hand an account identity to a share request by accident.
- `share_visit::admit` refuses management keys under the prefix (403 `not available through a
  share link`); `write::multipart` refuses `login/logout/chpw` there. The classification test
  keeps the two key lists complete.
- `Presented.share` (the old "a share password tried first, inside the main auth") is gone: the
  main realm never sees share locks.

### The share password, remembered (SECURITY §55)
- The app (`api.js unlockShare`) sends the password once in `x-fp-pw` (percent-encoded UTF-8)
  on `?ls` of the share root. The server answers with `fp_s_<key>` (`Path=/<shr>/<key>/`,
  `HttpOnly`, `SameSite=Lax`, `Secure` behind TLS, `shr-unlock` hours at most (default 7 days; option added at the user's request, session 008), never past the share's
  expiry). `url()` never puts a password into a share URL.
- Value: `v1.<issued>.<HMAC-SHA256(key | stored pw hash | issued)>`, keyed by
  `<hist>/fileparty-share-unlock.key`. Stateless; survives restarts; a changed password or a
  re-created share invalidates it; a stale one is cleared and the prompt comes back.
- A locked or dead share opened in a browser now gets the **app** (status 200), which asks for
  the password or says "this share link is not valid: it expired or was removed"; before, a
  direct navigation to a locked share got the bare text `sign in required`.
- The prompt shows "wrong password", "too many attempts, try again in N s/min" (429 +
  `Retry-After`), or the dead-link text. One prompt, no loop.

### Hardening summary (details in SECURITY §51–55)
| item | option (default) | where |
|---|---|---|
| anonymous-only under `/share/` | — | `fp-auth authenticate_visitor`, `ctx::Realm` |
| management refused under `/share/` | — | `share_visit::admit`, `write::multipart` |
| brute-force limit per IP / per share | `shr-pw-ip: 5,10`, `shr-pw-key: 20,10` | `fp-auth share_guard.rs` |
| headers, CSP, active content as download | — | `share_visit::harden`, `spa::SHARE_PAGE_CSP`, `file::serve` |
| chosen keys ≥ N chars, not plain | `shr-kmin: 12` | `ShareKey::chosen` (creation only) |
| maximum lifetime of new/extended shares | `shr-exp-max` (off) | `shares::capped` |
| unlock cookie | — (`shr-unlock`, default 7 days) | `fp-auth share_unlock.rs`, `ctx::who_visitor` |

### The shares UI (owner side)
- The share dialog's default key was 8 random characters, which the new rule refuses: the very
  first share anyone made after this change would have failed (screenshot in the session log).
  Now the key field is empty by default ("random (recommended)": the server's 16 characters),
  the refresh button makes a 16-character crypto-random key, and hints explain the key and
  password rules. A typed key under 12 characters is explained before the request.
- Control panel → shares: the copied link is the server's (`shr-site`), permissions read as
  words (`read · upload`), an expired share says "expired: +1h or +1d revives it", delete asks
  first. Clicking a share's key opens it as a visitor sees it (a password share asks for its
  password, even for its owner: anonymous-only).
- `web/test/share-ui.mjs` drives both in Chromium (18 checks, screenshots to `$SHOTS`).

## The nginx change (the deployment's config repo `services/apps/fileparty.nix`)
Before: `/share/` public with an `if ($args ~ …) { rewrite ^ /uri_with_query last; }`, an
internal `/uri_with_query` location with Authelia, and a public regex location
`~ ^/\.cpr/(?:.*/)?[^/]+\.(?:css|js)$`. After: one public location:
```nix
"/share/" = {
  upstream = "fileparty:3923";
  authelia = false;
  maxBody = "0";            # uploads into shares that grant write
  proxyBuffering = false;
};
```
It needs an image built from this branch (the pinned `sha-…` image still loads `/.cpr/ui/` and
still answers management under `/share/`); the commit there says so and is not deployed.

## What to watch
- **Builds**: `web/dist` is embedded at compile time; `crates/fp-http/build.rs` (from master,
  d76eea6) makes cargo rebuild when it changes. A page whose assets 404 means a stale embed.
- **Vite upgrades**: the `fp-asset-prefix` plugin fails the build if index.html has no
  `./`-relative tag any more; the integration test `share_assets_are_served_under_the_prefix`
  checks that a share page names `/share/.cpr/ui/assets/…` and that the file is served.
- **New query flags**: add them to `VISITOR_KEYS` or `MANAGEMENT_KEYS` in `share_visit.rs`;
  the test fails until you do.
- **Shared cargo target dirs**: two checkouts of this workspace must not share one target dir
  (cargo hashes path crates relative to the workspace, so they overwrite each other's
  artifacts; seen in this session as a "missing" field in a crate that clearly had it).
- **Owners testing their own password share** get the prompt (anonymous-only, by design).
- **Logues** (`.prologue.html`) inside a share do not run scripts (the page CSP).

_Updated in session-008 — 2026-11-28._
