# Command line and the no-config policy

`crates/fileparty/src/cli.rs`; `fileparty --help` prints the summary.

## Arguments, upstream style
- `-c PATH`: a config file, or a folder of `*.conf` files. Repeatable; read in order.
- `-v SRC:DST:PERMS`: a volume. The perms are colon-separated, each `PERM[,USER...]` (no users means
  everyone) or `c,FLAG[=VALUE]` (a volflag). SRC is relative to the working directory, and `~/`
  expands.
- `-a USER:PASS`: an account.
- Any `[global]` option as `-key`, `--key`, `--key=value` or `--key value`. Whether `--key x` means a
  key with a value or a flag followed by another argument is decided by `Global::takes_value`: an
  option takes a value exactly when setting it without one fails, so no option list is kept twice.
- Our own: `--check-config`, `--import-shares DB`, `-h/--help`, `-V/--version`.

All of it becomes config text (`[global]`, `[accounts]`, one `[/dst]` section per `-v`) and is
parsed after the config files by the same parser. A command line therefore means exactly what the
same lines would mean in a config. Values may not contain line breaks, so no argument can smuggle
in a second config line.

Difference from upstream: **an unknown option on the command line is an error** (exit 1). In a
config file it stays a warning, because configs carry upstream options we deliberately do not
implement; an argument typo is just wrong.

## Config discovery: explicit only
The user's choice (session 005): a config is used only when named, with `-c` or the `FILEPARTY_CONFIG`
environment variable (what the Docker image and systemd units set). Nothing is searched for, so a
stray `copyparty.conf` in some folder is never picked up by accident. Every config read is logged
(`config: PATH`).

## When no volumes are defined
| situation | upstream | ours |
|---|---|---|
| no config, no `-v` | current folder at `/`, read-write for everyone, on all interfaces | the same, but our default listen address is 127.0.0.1 (this machine only); a warning says what is shared and to whom |
| a config without volumes | starts, nothing readable ("failsafe": a lost config must not expose the working directory) | refuses to start (exit 1) and says how to add a volume; a server that can serve nothing is a mistake to report, not to run |
| inside a container, no volumes | the same failsafe | refuses to start (exit 1); container = `/.dockerenv`, `/run/.containerenv` or `$container` |

_Updated in session-005 — 2026-11-21._
