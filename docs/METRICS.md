# Metrics: `/.cpr/metrics` (`--stats`)

OpenMetrics (the Prometheus text format) for monitoring a server, ported from upstream's
`copyparty/metrics.py` with **the same metric names and units**, so a dashboard or an alert written
for upstream keeps working. Code: `crates/fp-http/src/metrics.rs`; tests:
`crates/fp-http/tests/metrics.rs` (who may read it, the index numbers, the request counter, the
`nos-*` switches).

## Turning it on, and who may read it

```
[global]
  stats               # /.cpr/metrics on
  stats-u: prom, ops  # accounts that may read it besides admins (optional)
  nos-dup             # accepted, nothing to switch off (see below)
```

- **Off by default.** While it is off, every request gets 403 (admins too).
- **On:** admins of at least one volume (the `A` permission anywhere; upstream's `avol`) and the
  accounts in `stats-u` (names compared case-insensitively). Everyone else, anonymous included,
  gets the same 403, so probing does not tell whether the feature is on.
- A Prometheus scraper signs in like any client: a password in `?pw=` or Basic auth, or (behind
  Authelia) whatever the proxy forwards. For example:

```yaml
scrape_configs:
  - job_name: copyparty
    metrics_path: /.cpr/metrics
    basic_auth: { username: prom, password: <its password> }
    static_configs: [{ targets: ["files.example:3923"] }]
```

## What it reports

Always:

| metric | type | meaning |
|---|---|---|
| `cpp_uptime_seconds` | gauge | time since the server started |
| `cpp_boot_unixtime_seconds` | gauge | when it started |
| `cpp_http_conns` | gauge | open client connections (connection slots in use, `nc`) |
| `cpp_http_reqs` | counter | requests handled since the start, every path (a router layer counts them) |
| `cpp_active_dl` | gauge | downloads in flight, as the control panel lists them: single files over 4 MiB, and every archive (upstream's threshold) |
| `cpp_active_bans` | gauge | client addresses banned right now |
| `cpp_total_bans` | counter | bans given since the start |

Per volume (`vol="/<vpath>"`), plus a `vol="total"` line where upstream has one:

| metric | switch to leave it out | meaning |
|---|---|---|
| `cpp_disk_size_bytes`, `cpp_disk_free_bytes` | `nos-hdd` | the filesystem holding the volume's root (`statvfs`) |
| `cpp_vol_bytes`, `cpp_vol_files` | `nos-vol` | files and bytes **from the index** (volumes with `e2d*` only; the root folder's totals) |
| `cpp_unf_bytes`, `cpp_unf_files` | `nos-unf` | unfinished up2k uploads (their full sizes) |

Filesystem and index reads run on a blocking thread, never on the request threads.

## What upstream reports that this does not

- **Indexer state** (`cpp_idle_vols`, `cpp_busy_vols`, `cpp_offline_vols`, `cpp_db_idle_seconds`,
  `cpp_db_act_seconds`, `cpp_hashing_files`, `cpp_tagq_files`, `cpp_mtpq_files`; `nos-vst`): our
  indexer has no matching notion of per-volume busy/idle states yet.
- **Duplicate files** (`cpp_dupe_bytes`, `cpp_dupe_files`; `nos-dup`): upstream itself calls
  this "very slow"; not ported.
- `vmaxb`/`vmaxn` headroom (`cpp_vol_free_bytes`, `cpp_vol_free_files`).

`nos-vst` and `nos-dup` are accepted (so an upstream config loads without a warning) and do
nothing.

## Checked

Besides the tests: a release build with `stats` and an admin account, three rate-limited
downloads running: `cpp_http_conns 5`, `cpp_http_reqs_total 5`, the volume's 1 file / 100000 bytes
from the index, the disk's size and free space, and 403 for an anonymous request.

_Written in session-006 — 2026-11-21._
