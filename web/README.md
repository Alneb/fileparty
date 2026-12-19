# web/: the UI built into fileparty

A Svelte app, started from `ui/` (session 005) and made native to this server:
- **Routed like the stock UI.** The server answers a browser opening a folder URL (`/music/`) with
  this app, and the app shows the folder at its own path. Moving between folders uses the History
  API, so deep links, reload and back/forward are plain URLs. In-app links carry `data-nav`
  (`src/lib/route.js`). Old hash links (`…#/music/`) are moved to their path.
- **Built into the binary.** `npm run build` writes `dist/`, which `crates/fp-http/src/spa.rs`
  embeds. Assets are served from `/.cpr/ui/assets/…` with content-hashed names, cached forever;
  the page itself is revalidated (ETag). A Rust build without `dist/` still works: browsers then
  get the stock UI.
- `ui: stock` in the config gives browsers upstream's stock UI instead; `ui: native` is the
  default.

`ui/` stays, and is maintained for upstream copyparty servers (served beside it, e.g. mounted at `/ui`).

Development: start fileparty on 127.0.0.1:3923 (or set `FP_SERVER`), then `npm run dev`. Vite
serves the app and proxies everything else to the server, so the app stays same-origin, as in
production.

Still inherited from `ui/` and to be simplified for this server (each is a server-side quirk fix
plus a removal here): the cross-origin mode (`?server=`, `?pw=` on every URL), HTML scraping of
the control panel, and the upstream-quirk workarounds in `src/lib/api.js`.
