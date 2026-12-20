import { defineConfig } from "vite";
import { svelte } from "@sveltejs/vite-plugin-svelte";

// No proxy: the client calls copyparty directly (see src/lib/api.js).
// Point the dev build at your server with VITE_COPYPARTY_SERVER, e.g.:
//   VITE_COPYPARTY_SERVER=http://127.0.0.1:3923 npm run dev
// (cross-origin requires copyparty started with: --acao '*' --allow-csrf)
export default defineConfig({
  plugins: [svelte()],
  // relative base so the built app works no matter which sub-folder of a
  // copyparty volume you drop it into.
  base: "./",
});
