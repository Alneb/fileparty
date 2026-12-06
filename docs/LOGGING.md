# Logging

The server logs to the terminal (stderr) always, and to a file with `lo`. Code: `crates/fp-log`
(the writer, the file, rotation), `crates/fp-http/src/access.rs` (the access line),
`crates/fp-db/src/{scan,hash}.rs` (indexer progress).

## What the user asked for (session 005)

- "make it better than the copyparty one", for the terminal and the file;
- readable text, "but more readable" than a plain key=value log;
- uses: who did what, debugging, security (bans, wrong passwords);
- the indexer: "dont say every single file you hash but say what its doing in each moment";
- old files: keep N days and compress (off by default, as upstream);
- one access line per request, written when it ends; long transfers also get a line while
  running.

## Line format

File (full date on every line, never colours; the first line of each opening names the zone):

```text
# fileparty 0.1.0: log opened 2026-11-21 12:48:40; times in this file are Europe/Berlin (UTC+01:00)
2026-11-21 12:48:40.101  info   server  config: /cfg/copyparty.conf
2026-11-21 12:48:40.230  info   server  listening on http://0.0.0.0:3923/
2026-11-21 12:48:41.002  info   index   index /music: scanned, 41210 files in 2304 folders (1.4 s)
2026-11-21 12:48:41.010  info   index   index /music: hashing the contents of 312 files (14 GiB) on 4 threads
2026-11-21 12:48:44.123  info   access  alice@192.168.1.5  GET /music/a.flac  200 OK, sent 31 MiB in 1.3 s (24 MiB/s)
2026-11-21 12:48:45.002  info   security  10.0.0.7: wrong password
2026-11-21 12:48:51.010  info   index   index /music: hashing, 120 of 312 files, 5.1 of 14 GiB (36%), 510 MiB/s, about 18 s left
2026-11-21 12:48:52.400  info   index   index: paused while uploads run
2026-11-21 12:49:03.900  info   index   index: uploads are done, carrying on
```

Terminal: the same without the date (`12:48:44.123  info   access  …`), coloured when stderr is
a terminal: the level (errors red, warnings yellow), the category cyan, an access line by its
status (4xx yellow, 5xx red, 3xx dim), extra fields dim.

- **Columns:** time, level, category, message. The level is lowercase for `info` and capitals
  for `WARN`/`ERROR`, so problems stand out when scrolling. The category is the part of the
  server that speaks, taken from the crate by shape (`fp_http::…` → `http`, `fp_db` →
  `index`, the binary → `server`, `access` for access lines); no list to keep up to date.
- **Fields** that are not part of the sentence follow in parentheses: `(db: /srv/hist/fileparty-shares.db, shares: 3)`.
- **Security:** wrong passwords, refused banned clients and new bans are their own category,
  `security`, written as sentences starting with the address (`10.0.0.7: wrong password`,
  `10.0.0.7 banned for 30 min: too many NotFound replies …`).
- **Multi-line messages** continue on indented lines, so every line of the file starts with a
  time or with whitespace (grep and `sort` keep working).
- **Control characters** in user-supplied text (a file name with a newline) are escaped in the
  access line: nobody can forge a log line by naming a file.
- **Passwords** never reach the log: the query is rebuilt without `pw` (upstream logs it).

## The access line

One line per request, written when the last byte went out (or the client left), not when the
headers were sent (our old line, and upstream's):

```text
alice@10.0.0.5  GET /music/a.flac  200 OK, sent 4.2 MiB in 1.3 s (3.2 MiB/s)
10.0.0.9  GET /big.iso  200 OK, but the client left after 1.1 GiB of 4.0 GiB (2 min 05 s)
alice@10.0.0.5  PUT /in/x.bin  201 Created, received 1.0 GiB in 3.0 s (340 MiB/s)
10.0.0.5  GET /  304 Not Modified in 2 ms
alice@10.0.0.5  GET /big.iso  still sending: 2.0 GiB of 4.0 GiB so far, 1 min 00 s (34 MiB/s)
```

- `who` is `account@address` when signed in, the address alone otherwise (behind a proxy, the
  address the `xff-src`/`rproxy` rules accept).
- A transfer running longer than a minute gets a "still sending/receiving" line every minute.
- How it works: the request and the response bodies are wrapped in counters sharing one
  record; the record writes the line when the last of them is dropped. A response hyper stops
  reading once its announced length went out counts as complete; one dropped before that is
  "the client left".
- `lf-url` (upstream's option and default, `^/\.cpr/|[?&]th=[xwjp]|/\.(_|ql_|DS_Store$|localized$)`)
  keeps the UI's own files, thumbnails and macOS litter out of the log; `lf-url:` (empty) logs
  everything. The reference deployment's health check (`/?reset=/._`) is skipped by the default too.
- With `RUST_LOG=warn` (the bench) the record is not even created.

## The file

- `lo: PATH` is a strftime pattern formatted with each line's time (`log/fileparty-%Y-%m%d.log`): when
  the name changes the old file is closed and a new one opened, so a date in the name rotates
  daily. Folders are created as needed. Files are appended to, never truncated.
- Written by one thread behind a bounded queue (16k lines): a slow or full disk never stalls a
  request. Lines that do not fit are counted, and a line in the file says how many are missing.
  When the file cannot be opened, stderr says so once a minute.
- Lines from before the config was read (startup, config warnings) are kept and written to the
  file once it is known, so the file has the whole story of a start.
- `SIGHUP` closes and reopens the file (logrotate's move-then-signal). Only caught when `lo` is
  set; without a file SIGHUP still stops the server, as before.
- `.xz`/`.gz` at the end of `lo` (upstream compresses on the fly): ours writes plain text, which
  stays readable with `tail -f` while the server runs, and says so in a warning; `lo-keep`
  compresses finished files.
- On exit the queue is flushed (up to 2 s).

### `lo-keep: DAYS` (new; off by default, as upstream)

Each time a new file is opened (start, and each roll), files of the same pattern in the same
folder are tidied on a separate thread: finished ones are gzipped (`x.log` → `x.log.gz`, keeping
the original's modification time, so its age still counts from its last line), and those whose
last line is older than DAYS are deleted. "Of the same pattern" is decided by shape: the file
name with every `%x` as a one-or-more-character wildcard, plus an optional `.gz`. The file being
written is never touched; a pattern with `%` in a folder name is not tidied (which folders
would be ours?).

## The indexer

Phase lines and progress, never one line per file:

- a scan: `index /music: scanned, 41210 files in 2304 folders (1.4 s)`, and every 10 s while a
  long one runs: `index /music: scanning, 1200 folders so far, now in /Artists/B`;
- hashing: a start line with the count, size and threads; every 10 s `hashed X of Y files, A of
  B (P%), speed, about T left`; a line naming any file of 1 GiB or more as it starts (it can
  take minutes); an end line with the totals and speed;
- pausing for uploads: said once a pause has lasted 2 s (not for every upload's short hold),
  and "carrying on" when they are done;
- media tags: `index /music: media tags read from 812 files`.

The 10 s is upstream's `scan-pr-r` default.

## Options

| Option | Upstream | Ours |
|---|---|---|
| `lo PATH` | file, `.xz` compressed on the fly | file, plain; `.xz` stripped with a warning |
| `lo-keep DAYS` | — | gzip finished files, delete after DAYS |
| `q` | quiet stdout | terminal shows warnings and errors only; the file gets everything |
| `ansi` / `no-ansi`, `NO_COLOR` | colours | same (terminal only; the file never has colours) |
| `log-utc` | UTC times | same; the file header says UTC |
| `lf-url RE` | skip URLs | same, same default |
| `flo`, `no-logflush`, `logrot-sig` | file format, flushing, rotate signal | accepted: ours never colours the file, flushes per batch, reopens on SIGHUP |
| `rlo`, `log-tdec`, `log-date` | rotation counters, decimals, date format | warned as not implemented: the format is fixed |
| `RUST_LOG` | — | what is logged (default `info`; e.g. `RUST_LOG=debug,hyper=info`) |

## Not done (yet)

- Only wrong passwords and bans are in the `security` category so far (`grep ' security '`);
  refused permissions are access lines (403) like any other.
- No JSON output (the user chose readable text).

_Updated in session-005 — 2026-11-21._
