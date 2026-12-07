# fileparty

A file server in Rust that speaks copyparty's HTTP API and config format, with its own built-in
Svelte web UI, WebDAV, office editing through WOPI, thumbnails (pictures, camera RAW, video,
audio spectrograms, PDF, office), audio transcoding, shares and API tokens.

It is an independent reimplementation — it contains no [copyparty](https://github.com/9001/copyparty)
code — built to replace one specific HTTP + WebDAV + WOPI deployment. FTP/SFTP/SMB/TFTP and
mDNS/SSDP are out of scope.

- Compatible: copyparty clients and configs keep working ([docs/API-COMPAT.md](docs/API-COMPAT.md)).
- Safer by design: media tools run sandboxed, paths are contained, cross-site writes are
  refused ([docs/SECURITY.md](docs/SECURITY.md)).
- Automatable: secrets live in files and are generated when missing; nginx only asks the
  server whether a token is valid ([docs/AUTOMATION.md](docs/AUTOMATION.md),
  [docs/TOKENS.md](docs/TOKENS.md)).

**Status:** feature-complete and benchmarked against upstream (faster in general; ~20× the
throughput under concurrent load — [docs/PERFORMANCE.md](docs/PERFORMANCE.md)), but not yet run
in production. Treat it as pre-release until a side-by-side cutover has happened.

## Build and run
```sh
(cd web && npm ci && npm run build)      # the UI is embedded in the binary
cargo build --release
target/release/fileparty -v /srv/files:files:r      # or: -c /etc/fileparty/fileparty.conf
```
Container: `podman build -t fileparty .` ([docs/DOCKER.md](docs/DOCKER.md); runs as uid 1000).

## Checks
`bash docs/scripts/gate.sh` (JS unit tests, clippy, workspace tests); CI runs the same.

Everything else: [docs/INDEX.md](docs/INDEX.md).

## Licence
GNU AGPL-3.0-or-later ([LICENSE](LICENSE)): if you run a modified fileparty for others over a
network, offer them its source. It contains no copyparty code (copyparty's MIT attribution is kept
where fileparty follows its protocol) and links `rawler` (LGPL-2.1, used under the GPL as its
§3 allows); see [NOTICE](NOTICE).
