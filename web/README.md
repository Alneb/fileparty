# The web app

A Svelte 5 app, built into the fileparty program.

- `npm run build` writes `dist/`, which `crates/fp-http/src/spa.rs` embeds. Its files are served from
  `/.cpr/ui/`.
- The server answers a browser that opens a folder (`/music/`) with this app, which shows that
  folder. Moving around uses the browser's history, so links, reload and back work as usual.
  Links inside the app carry `data-nav` (`src/lib/route.js`).

## Working on it

Start fileparty on 127.0.0.1:3923, or set `FP_SERVER` to its address, then:

```sh
npm ci
npm run dev
```

Vite serves the app and passes everything else to the server.

`npm run build` and the tests in `test/`: each file says at the top how to run it.

How it behaves on a phone, and the phone's test: [docs/PHONE.md](../docs/PHONE.md).
