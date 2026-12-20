# The built-in web UI (`web/`)

## Why
The plan's headline is "with the Svelte UI, stock UI as backup". No phase had a step for serving
the Svelte UI from the server itself, though. On the reference deployment it came from a separate image mounted as
an `/ui` volume, plus an nginx rule redirecting browsers to `/ui/#/…`. A bare `fileparty` gave
browsers the stock UI. The user caught it in session 005 ("the old ui is the default why doesnt it
use the svelte one").

## Decisions (the user's, session 005)
- **A separate app, `web/`, adapted natively to this server.** It started as a copy of `ui/`.
  `ui/` is kept and maintained for upstream copyparty servers.
- **Routed the same way as the stock UI:** a folder URL shows that folder. No hash routes, no `/ui`
  prefix, no redirect.

## How
- `crates/fp-http/src/spa.rs` embeds `web/dist` (rust-embed, `allow_missing`) and serves:
  - `page()`: `index.html` for a browser's folder request (the old `stock::browser` spot in
    `dispatch::get_any`, after `?b`, the terminal text listing and the other query flags);
  - `asset()`: `/.cpr/ui/<path>`. Assets are immutable-cached; the page is `no-cache` + ETag.
- The `ui` option (`fp_config::global::Ui`) is `native` (the default) or `stock`. With `native`
  but no built `dist/`, browsers get the stock UI.
- `web/src/lib/route.js`: `currentPath()` (the page's own path; an old `#/x` hash is moved to the
  path), `go()` (pushState plus listeners), `onNavigate()` (also covers popstate), `pathUrl()`
  (each segment percent-encoded), and a click handler for `a[data-nav]`. `App.svelte`'s hash
  routing was replaced with it. `navigate()` always adds the folder's trailing slash.
- The vite base was `/.cpr/ui/` (absolute: the page may be at any depth). Since session 008 the
  build is relative and index.html gets its base per page (`/.cpr/ui` or `/<shr>/.cpr/ui`), see
  [REFACTOR-shares-path.md](REFACTOR-shares-path.md). The dev server proxies
  everything else to a running fileparty (`FP_SERVER`).
- `api.js` no longer hides "the volume the UI is served from" (`UI_ROOT`): there is none now.

## Verified
Headless Chromium against a bare `fileparty` (`scratchpad/nav.mjs`, session 005):
- `/music/` renders;
- double-clicking a folder goes to `/music/a%20b/` with no reload, and its file is listed;
- Back returns to `/music/`;
- no page errors. The only 404s are folder-cover probes (`?th=w` on folders without a cover),
  which are expected.

## Links (session 005, the user: "make sure the links and shares work well now, there were two
kind links before")
- Folder links are plain paths; copy-link in the context menu gives the folder URL, and files give
  the file URL.
- Shares: before, the control panel offered an "app link" (`/ui/#/share/k`) and a "direct link".
  Now there is one link, the server's own `/share/<k>/`: a browser gets the app, and curl or a
  player gets the files. Verified in Chromium: the share's folder renders in the app, and a file
  inside it is served directly.
- Old links (`/ui/#/x`, the reference deployment's earlier share links, bookmarks): where `/ui` means nothing (no
  volume mounted there, no real `ui` entry; `dispatch::ui_exists`), a browser navigation that would
  fail (401/403/404) gets the app, which moves `#/x` to `/x`. Verified with `/ui/#/share/tst2/`,
  which lands on `/share/tst2/`. API requests (`/ui/?ls`) are unchanged.
- Dead share links: a missing, expired or orphaned share now answers **404 "this share link is not
  valid: it expired or was removed"** (`VfsError::ShareGone`). Before, an anonymous visitor got 401
  "sign in required", and the UI showed a password prompt for a share that no longer existed. The
  wording is the same for every cause, so keys still cannot be probed. A password-protected share
  (`VfsError::ShareLocked`) is always 401, signed in or not, so the UI's password prompt appears;
  a signed-in visitor used to get a 404 there. Tests in `fp-vfs` `share_tests`.

## Next
- Remove the inherited cross-origin and quirk code (see `web/README.md`).
- The reference deployment: once it runs fileparty, the `/ui` volume, the nginx redirect and `shr-site: …/ui/#/`
  can go (share links become `/share/<key>/`). Not changed from here: it is another repo.

_Updated in session-005 — 2026-11-21._

_Updated in session-008 — 2026-11-28 (asset base per page)._
