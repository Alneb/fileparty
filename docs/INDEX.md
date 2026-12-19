# fileparty: documentation index

fileparty is a file server in Rust that speaks [copyparty](https://github.com/9001/copyparty)'s
HTTP API and config format, with its own built-in Svelte web UI (`web/`). It was written to
replace copyparty in one homelab deployment — nginx in front, an SSO gateway, several disk pools
and an office editor — called **the reference deployment** in these docs.

## Start here
- [ARCHITECTURE.md](ARCHITECTURE.md): crate map, request flow, and the invariants every change must keep.
- [REFACTOR-port.md](REFACTOR-port.md): why fileparty exists, what changes from upstream, and how the port went phase by phase.
- [API-COMPAT.md](API-COMPAT.md): the endpoint matrix (upstream behaviour, ours, and who depends on it).
- [UNPORTED.md](UNPORTED.md): every upstream option fileparty does not recognise (generated diff), with the notable gaps explained.
- [SECURITY.md](SECURITY.md): every upstream security weakness we fix: upstream's behaviour, the risk, what we do instead, and the tests; plus each review since.
- [REFACTOR-rename.md](REFACTOR-rename.md): the rename from the working title copyparty-rs (crates `cpr-*` → `fp-*`, state files `cpr-*` → `fileparty-*`) and how to upgrade an existing install by hand.

## Features
- [THUMBNAILS.md](THUMBNAILS.md): `?th`, decoders, the sandbox, the cache, office pages through an office converter.
- [WEBDAV.md](WEBDAV.md): WebDAV methods, the lock policy, `daw`/`davauth`, client test results.
- [WOPI.md](WOPI.md): office editing through WOPI: sessions, file ids, locks shared with WebDAV, the editor's calls, the editor gate (`wopi-gate`: the editor's host only for browsers with a live session's cookie).
- [TOKENS.md](TOKENS.md): API tokens (owner-scoped, hashed), the nginx gate `/.cpr/auth`, the tokens tab.
- [AUTOMATION.md](AUTOMATION.md): secrets in files (`file:` passwords, `[tokens]`, generated when missing), the nginx snippet, NixOS and Docker (non-root).
- [METRICS.md](METRICS.md): `/.cpr/metrics` with `--stats`: OpenMetrics for Prometheus, who may read it, every metric.
- [LOGGING.md](LOGGING.md): the log (terminal and `lo` file): line format, the access line, rotation and `lo-keep`, options against upstream.
- [CLI.md](CLI.md): command line (upstream style), config discovery (explicit only), what a run without volumes does.
- [DOCKER.md](DOCKER.md): the container image: stages, full static ffmpeg, running it, config and failsafe; the published `ghcr.io` images and the versioned release workflow (binaries + image on a version bump).

## The web UI
- [REFACTOR-native-ui.md](REFACTOR-native-ui.md): the built-in Svelte UI (`web/`): routed like the stock UI, embedded in the binary.
- [WEB-PARITY.md](WEB-PARITY.md): what the native UI had to gain to match the stock copyparty UI.
- [REFACTOR-shares-path.md](REFACTOR-shares-path.md): a share link needs nothing outside `/share/`, management refused there, anonymous visitors, the per-share unlock cookie, throttling, headers, key rules.
- [REFACTOR-login-sessions.md](REFACTOR-login-sessions.md): account sign-in: persisted sessions, cookie lifetime, log out everywhere, one rule for `?pw=`/Basic/the form.
- [REFACTOR-atlas-ui.md](REFACTOR-atlas-ui.md): the current look: surfaces with hairlines, settings and control panel in a two-column settings layout, one preferences store, status bar, light/dim/dark themes.

- [VIDEO-PLAYER.md](VIDEO-PLAYER.md): the lightbox video player: keys that work wherever the focus is, sidecar subtitles (SRT, Windows-1252), resume, what is left for the server (embedded MKV subtitles).

## Quality
- [PERFORMANCE.md](PERFORMANCE.md): benchmark method (`tests/bench/bench.py`), results against upstream, causes found and fixes.
- [KANI.md](KANI.md): Kani model-checking proofs (path normalisation, the upload chunk arithmetic): what is proven and why.
- `scripts/gate.sh` (JS unit tests, clippy, tests), `scripts/ui-smoke.sh` (browser smoke test against a real server), `scripts/fuzz.sh`.

