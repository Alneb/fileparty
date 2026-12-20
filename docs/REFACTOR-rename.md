# The rename: copyparty-rs → fileparty (2026-12-05)

The project started under the working title **copyparty-rs**, and its crates and state files
carried a `cpr` prefix. The binary was already called `fileparty`. Before the first public
release everything was renamed to match it. The user, 2026-12-05: "we need to finish this by
renaming everything from the copyparty-rs era, including the crates".

There is **no migration code**. The user, the same day: "i dont want any migration things in the
code", "the server we can just start from scratch or migrate from copyparty not our previous
version", "or just rename manually". An existing install is upgraded by hand (below); importing
from upstream copyparty (`--import-shares`, upstream password hashes, upstream configs) is
unchanged.

## What was renamed
| what | before | after |
|---|---|---|
| crates (directories, package names) | `cpr-http`, `cpr-vfs`, `cpr-up2k`, `cpr-config`, `cpr-db`, `cpr-auth`, `cpr-thumb`, `cpr-dav`, `cpr-wopi`, `cpr-archive`, `cpr-sandbox`, `cpr-log` | `fp-http`, `fp-vfs`, … (`fp_http::…` in Rust); the binary crate stays `fileparty` |
| fuzz crate | `cpr-fuzz` | `fp-fuzz` |
| index database (per volume hist folder) | `cpr-index.db` | `fileparty-index.db` |
| state in the global `hist` | `cpr-sessions.db`, `cpr-tokens.db`, `cpr-shares.db`, `cpr-wopi.db`, `cpr-chpw.json`, `cpr-share-unlock.key` | `fileparty-sessions.db`, `fileparty-tokens.db`, `fileparty-shares.db`, `fileparty-wopi.db`, `fileparty-chpw.json`, `fileparty-share-unlock.key` |
| API token prefix | `cpt_…` | `fpt_…` |
| session cookie value prefix | `cps_…` | `fps_…` (cookie *names* `cppwd`/`cppws` are upstream's and stay) |
| share unlock cookie | `cpr_s_<key>` | `fp_s_<key>` |
| app → server share password header | `x-cpr-pw` | `x-fp-pw` |
| token gate answer header (nginx `auth_request`) | `x-cpr-user` | `x-fp-user` (`$upstream_http_x_fp_user`) |
| config path environment variable | `CPR_CONFIG` | `FILEPARTY_CONFIG` |
| HMAC domain labels (session stamps, unlock cookies) | `cpr-…` | `fp-…` |
| log target names | `cpr_http::…` (shown without the prefix) | `fp_http::…` (same display) |
| example log file pattern in docs | `log/cpr-%Y-%m%d.log` | `log/fileparty-%Y-%m%d.log` |

**Not renamed, on purpose:** the URL prefix `/.cpr/…` (`/.cpr/ui`, `/.cpr/auth`, `/.cpr/th`,
`/.cpr/metrics`, …). It is upstream copyparty's own prefix, and clients, bookmarks and nginx
configs depend on it (API-COMPAT.md). The same goes for the cookie names `cppwd`/`cppws` and every
other upstream wire name.

## Upgrading an existing install by hand
Stop the service, then in the global `hist` folder:
```sh
cd /path/to/hist
for n in sessions tokens shares wopi; do
  for s in "" -wal -shm; do [ -e cpr-$n.db$s ] && mv cpr-$n.db$s fileparty-$n.db$s; done
done
[ -e cpr-chpw.json ] && mv cpr-chpw.json fileparty-chpw.json
[ -e cpr-share-unlock.key ] && mv cpr-share-unlock.key fileparty-share-unlock.key
```
and in every volume's index folder (`<hist>/<hash>/`, or `<volume>/.hist` without `hist`):
```sh
for s in "" -wal -shm; do [ -e cpr-index.db$s ] && mv cpr-index.db$s fileparty-index.db$s; done
```
Skipping the index rename only costs a full rescan.

What still changes for users after that:
- **Everyone signs in once more.** Session tokens kept their stored rows, but the session-stamp
  HMAC label changed, so old sessions no longer verify.
- **API tokens must be made again** (`fpt_…`). Old `cpt_…` tokens are refused. Update scripts and
  `[tokens]` secret files (a `cpt_` file is not a token any more; delete it and a new one is
  generated).
- **Password-protected shares ask for their password again** (new cookie name and HMAC label).
- **nginx:** a config that reads `$upstream_http_x_cpr_user` must read `$upstream_http_x_fp_user`.
- **Environment:** `CPR_CONFIG` → `FILEPARTY_CONFIG`.

## How it was done
- A script applied the table above to every tracked text file (except `reference/`, the
  upstream snapshot, and the session logs, which are history), then `git mv crates/cpr-* crates/fp-*`.
  Everything left over was checked by hand: the only remaining `cpr` strings are the `/.cpr/` URLs.
- Checks after the rename: clippy (`-D warnings`, all targets), the JS unit tests, both UI
  builds, the browser smoke test (138 checks against the rebuilt binary), and targeted tests of
  fp-config, fp-auth and fp-http `share_visit`. The full suite runs on CI.

