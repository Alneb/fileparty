# Contributing

Bug reports and pull requests are welcome. For a bug, include the version (`fileparty -V`), the
relevant part of your config without passwords, and the log lines around it. Security problems:
[docs/SECURITY.md](docs/SECURITY.md).

## Building and testing

```sh
(cd web && npm ci && npm run build)
cargo build                                  # target/debug/fileparty
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

The tests use ffmpeg, poppler, bubblewrap, aria2 and curl, and skip what is missing. GitHub runs the
same checks. Tests in a browser are in `web/test/*.mjs`; each file says at the top how to run it, for
example `node web/test/downloads-ui.mjs target/debug/fileparty`.

For work on the web app, `cd web && npm run dev` reloads on changes. Point it at a running server
with `?server=http://localhost:3923` in the address, and list the dev server's origin in that
server's `acao`.

## Where things are

| | |
|---|---|
| `web/` | the web app (Svelte 5) |
| `ui/` | an older version of it, for use with a copyparty server; not part of fileparty |
| `crates/fileparty` | the program: command line, start, stop |
| `crates/fp-http` | requests and answers |
| `crates/fp-config` | the config format and every option |
| `crates/fp-vfs` | shared folders, permissions, opening files |
| `crates/fp-auth` | accounts, sessions, tokens, bans |
| `crates/fp-db` | the index and search |
| `crates/fp-up2k` | uploads, and every other change to files |
| `crates/fp-thumb`, `crates/fp-sandbox` | thumbnails, audio, and running outside programs safely |
| `crates/fp-fetch` | downloads, aria2, curl, qBittorrent |
| `crates/fp-dav`, `crates/fp-wopi`, `crates/fp-archive`, `crates/fp-log` | WebDAV, office editing, zip and tar, logs |

## Rules worth knowing

- Files are opened only through `fp_vfs::resolve()`. It checks permissions and keeps paths inside
  the shared folder.
- Nothing that indexes may hold a lock an upload needs.
- An error is an `ApiError`. The API never answers with a redirect.
- copyparty's formats stay compatible where its clients depend on them.
- A change comes with a test, and with its line in the docs.

By contributing you agree that your work is published under the
[AGPL-3.0-or-later](LICENSE).
