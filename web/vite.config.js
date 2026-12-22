import { defineConfig } from "vite";
import { svelte } from "@sveltejs/vite-plugin-svelte";

// Built into fileparty (crates/fp-http/src/spa.rs): the server answers a browser opening a
// folder URL with dist/index.html. The same immutable asset files are served at two places:
// /.cpr/ui/ for the main app and <shr>/.cpr/ui/ (e.g. /share/.cpr/ui/) for share visitors, so a
// share link needs nothing outside the share prefix.
//
// So the build base is relative ("./"): every chunk, stylesheet, worker and wasm file finds its
// neighbours relative to its own URL (import.meta.url), wherever it is served from. Only
// index.html, which is served at every folder path, cannot be relative: it names its assets as
// `%FP_UI%/assets/…`, and the server fills in the right prefix for each page (spa::page).
//
// Development: `npm run dev` with a fileparty on 127.0.0.1:3923; vite serves the app at
// /.cpr/ui/ and proxies every request it does not serve itself to it (same-origin as in
// production).
const server = process.env.FP_SERVER || "http://127.0.0.1:3923";

/** The placeholder the server replaces with the asset prefix (keep in step with spa.rs). */
const ASSET_PREFIX = "%FP_UI%";

/** index.html: `./assets/x` → `%FP_UI%/assets/x`. Runs after vite has written its tags. */
const prefixPlaceholder = {
  name: "fp-asset-prefix",
  apply: "build",
  transformIndexHtml: {
    order: "post",
    handler(html) {
      const out = html.replace(/(\s(?:src|href)=")\.\//g, `$1${ASSET_PREFIX}/`);
      // a vite upgrade that changes how relative tags look must fail the build, not ship a
      // page whose assets 404 at every folder depth
      if (!out.includes(ASSET_PREFIX)) throw new Error("fp-asset-prefix: no ./ asset tag in index.html");
      return out;
    },
  },
};

export default defineConfig(({ command }) => ({
  plugins: [svelte(), prefixPlaceholder],
  base: command === "build" ? "./" : "/.cpr/ui/",
  server: {
    proxy: {
      "^/(?!\\.cpr/ui/|@|src/|node_modules/).*": {
        target: server,
        changeOrigin: false,
        // opening a folder in the browser: the page from here, not the one built into the server
        bypass: (req) => (req.headers["sec-fetch-dest"] === "document" ? "/.cpr/ui/index.html" : undefined),
      },
    },
  },
}));
