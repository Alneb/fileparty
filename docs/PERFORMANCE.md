# Performance against upstream

The user's goal (session 005): "faster in general; slower during indexing is acceptable, but I'd
rather it did not happen". This file holds the method, the measurements and what each finding
changed.

## Method: `tests/bench/bench.py`
- One server at a time on the same data (`local/bench/data`, git-ignored, ~2.3 GB: a 1 GiB file,
  200 × 200 files of 32 KiB, a folder of 10 000 entries) and the same config (`e2ds`, hist per
  server, access logs off: upstream `-q`, ours `RUST_LOG=warn`). Release build. Page cache warmed
  before each server starts. `--quick` uses small data for a smoke run; `--only up,rs` and `--bin`
  pick servers.
- **Index**, twice on a fresh index each time:
  - A, no load: start → idle (CPU below 5 % of a core for 2 s). Peak RSS and CPU seconds are
    recorded too.
  - B, with load: a client offers 10 small up2k uploads per second into the volume being indexed.
    That gives latency during indexing (the user's top pain point) and the same latency again once
    idle.
  - **Idle only counts after the server has been busy** (half a core over 1 s), with a 15 s grace
    period for a server with nothing to do. Upstream starts indexing about 2 s after it starts
    listening (the `deferred_init` thread). Without that rule, the first bench run measured the
    quiet gap and reported upstream at 1.2 s and 0.8 CPU-s. Sampling it by hand showed about 10 s
    and 9.2 CPU-s for all 50k files.
- Then: `?ls` on 10k entries (with and without `?pw=`) and on 200; 1 GiB download; Range 1 MiB;
  32 KiB GET; up2k 1 GiB with 4 parallel chunk posters; 10 KiB files; zip/tar of one folder and
  tar of everything; name and size searches; a 50-client mixed load for 20 s; resources at the end.
- Raw results: `local/bench/results-*.json`; logs: `local/bench-full-*.log`.
- `perf` is not permitted on this machine (`perf_event_paranoid`). Profile with `strace -c -f -p`,
  `eu-stack -p`, and the server's own timing logs (`RUST_LOG=info`: "scan done … secs",
  "contents hashed").

## Run 1 (before), 2026-11-21: what was slower
| measure | upstream | ours |
|---|---:|---:|
| index 50k files (corrected by hand, see above) | ~10 s | 37.5 s |
| 1 GiB download | 2571 MB/s | 1776 MB/s |
| Range 1 MiB p50 | 1.01 ms | 1.36 ms |
| 32 KiB GET p50 | 0.45 ms | 0.54 ms |

Causes found and fixed:
- **Hashing committed one SQLite transaction per file**: 7 `fcntl` locks and ~5 WAL `pwrite`s per
  file, on one nice-19 thread. 10 000 files of 100 bytes took 19 s. Now `fp_db::hash`:
  - each batch of 256 rows is hashed by `hash_threads()` scoped workers, the same count as
    upstream's `--hash-mt` default (`min(cores, 5 if cores > 8 else 4)`);
  - each worker runs at nice 19 / I/O class idle and pauses while uploads hold busy guards;
  - one transaction per batch;
  - small files get a read buffer of their own size, not 1 MiB each.

  The same 10k files now take 0.8 s.
- **A fresh SQLite connection per volume per request** (search, listing): the open, WAL mapping,
  pragmas, schema parse and version check cost more than a small listing's query. Now
  `fp_db::read_pool`:
  - idle read-only connections are kept per index path, at most 8;
  - a connection is reused only while the path still names the same file (dev + inode), so a
    rebuilt or deleted index gets new connections;
  - a search's deadline (its progress handler) is cleared before a connection goes back.
- **File bodies did several blocking-pool round trips per piece** (tokio `File` + seek +
  `ReaderStream` of 256 KiB). Now `file::pread_body`: positioned reads of 512 KiB on the blocking
  pool, with the next piece read while the current one is sent.

## Run 2 (after), 2026-11-21 (`results-20261121-044221.json`)
| measure | upstream | fileparty | rs vs upstream |
|---|---:|---:|---:|
| start: listening (s) | 0.91 | 1.11 | 0.82× |
| index: start → idle, no load (s) | 13.3 | 13.5 | 0.99× |
| index: CPU s | 8.2 | 9.3 | 0.88× |
| index: peak RSS (MiB) | 111.1 | 29.4 | 3.78× better |
| index: start → idle, with uploads (s) | 13.3 | 14.4 | 0.92× |
| upload 64 KiB during index p50 (ms) | 3.05 | 2.56 | 1.19× better |
| upload 64 KiB during index max (ms) | 2242.7 | 120.2 | 18.7× better |
| uploads done during index (10/s offered) | 102 | 139 | 1.36× better |
| upload 64 KiB idle p50 (ms) | 2.36 | 1.71 | 1.38× better |
| ?ls 10k entries p50 / p99 (ms) | 225.6 / 343.9 | 68.7 / 457.7 | 3.28× better / 0.75× |
| ?ls 10k with ?pw= p50 (ms) | 155.6 | 62.1 | 2.50× better |
| ?ls 200 entries p50 (ms) | 4.6 | 1.09 | 4.22× better |
| download 1 file (MB/s) | 3705 | 5051 | 1.36× better |
| Range 1 MiB p50 (ms) | 0.42 | 0.50 | 0.84× |
| GET 32 KiB p50 (ms) | 0.38 | 0.22 | 1.73× better |
| up2k big file (MB/s) | 44.1 | 38.5 | 0.87× |
| up2k 10 KiB files (files/s) | 208.9 | 253.8 | 1.21× better |
| zip folder / tar folder / tar all (MB/s) | 382 / 331 / 151 | 907 / 1015 / 797 | 2.4× / 3.1× / 5.3× better |
| search name / size p50 (ms) | 1.44 / 1.19 | 0.55 / 0.39 | 2.6× / 3.1× better |
| mixed load, 50 clients (req/s) | 261 | 5442 | 20.8× better |
| mixed load p99 (ms) | 1860 | 25.9 | 71.8× better |
| peak RSS (MiB) / threads | 188 / 121 | 125 / 73 | 1.5× / 1.7× better |

The machine was shared during both runs (load ~7 on 16 cores; another session's rustc, and
syncthing). Differences under ~15 % on sub-millisecond measures are within run-to-run noise.

## Run 3 (session 007, 2026-11-22): the two "still slower" items, re-measured
Method: `tests/bench/micro.py [rounds]` (bench.py's `Server`/`Client`, same data and config), both servers
started and idle (index done), then **4 rounds alternating the order** (rs/up, up/rs, …), each
round 300 random Range 1 MiB reads and 30 `?ls` of the 10k folder on one keep-alive connection,
after a warm-up. Machine: load ~3, **9 GB of swap in use** (other sessions), so tails are noisy.

| (ms) | ours p50 / p99 | upstream p50 / p99 |
|---|---|---|
| Range 1 MiB (1,200 reads) | 0.64 / 7.3 | 1.54 / 57.9 |
| `?ls` 10k (120 listings) | 73 / 78 | 142 / 228 |

- Range: per round, both servers move between ~0.4 and ~2.6 ms with the machine; in each one's
  quietest round they are level (ours 0.42, upstream 0.45). **Not slower; no change made** (no
  evidence for the `spawn_blocking` theory).
- `?ls` 10k: ours is ~2× faster at p50 and ~3× at p99, in every round. The run-2 tail (458 ms)
  came from listing while the indexer was still writing; idle, the tail is gone.
- up2k end-to-end with OpenSSL hashing: **still not measured** — the machine is swapping again
  (the condition that voided the last attempt). To do on a quiet machine.

## Still slower, to look at (as of run 2; see run 3 above)
- ~~Range 1 MiB (0.50 vs 0.42 ms)~~: level in run 3.
- up2k 1 GiB (38.5 vs 44.1 MB/s; both far below the disk): chunk write and verify path. Run 1 had
  us faster (40.2 vs 33.7), so this may be noise. Measure several times before changing anything.
- ~~`?ls` 10k p99 (458 vs 344 ms)~~: run 3, idle: 78 vs 228 ms (ours better).
- Index CPU (9.3 vs 8.2 s) at equal wall time: the scan (3.7 s for 40k files) does one `statx`
  per entry plus a per-folder transaction.

## up2k uploads (session 005, the user: "up2k needs to be as fast or faster")
- **The old up2k rows measured the disk.** This machine's `/home` writes 19–25 MB/s (`dd …
  conv=fdatasync`) and is 99 % full, so both servers' ~40 MB/s were the disk plus page cache. The
  bench now puts the upload volume in `/dev/shm` when it fits (`UP_ROOT`; upstream needs `wram`
  for that).
- **The client's hashing was inside the timing.** The bench client hashed the whole GiB (~1.7 s)
  before its first request. Now `chunk_hashes()` runs first and only the transfer is timed. (The
  web client hashes while it uploads.)
- Measured with both fixes, 4 connections, quiet machine: **ours 1,350–1,358 MB/s, upstream
  1,257–1,296 MB/s**, both at ~2.9 s server CPU per GiB. With 8 connections, results varied too
  much to rank either server (ours 1,048–1,502, upstream 1,307–1,729); on average, ours used more
  user CPU (3.3 vs ~2 s per GiB).
- **The user-CPU gap is SHA-512.** OpenSSL's hand-tuned AVX2/BMI2 assembly (what upstream's Python
  uses) hashes 1.4–1.6× faster than the `sha2` and `ring` crates on this CPU (no SHA-512
  instructions): 497–626 vs 309–441 MB/s, `fp-up2k` `tests::sha512_speed`. All SHA-512 in
  `fp-up2k` (chunks, warks, the indexer's content hash) now goes through `fp_up2k::hash::Sha512`,
  backed by the system OpenSSL (the image gets `libssl3t64`). Results are identical to `sha2`
  (test `matches_the_reference_and_is_incremental`).
- **Body frames are batched** (`write::pipe`): hyper's frames of tens of KiB are coalesced into
  1 MiB batches before crossing to the blocking writer (one wakeup and one `pwrite` per MiB:
  1,058 `pwrite`s per GiB), and `write_chunks` no longer copies frames. CPU did not drop
  measurably from this alone; it removes per-frame overhead for every write path (PUT, forms,
  office saves).
- **Still to measure:** the end-to-end comparison with OpenSSL hashing. The last attempt ran while
  the machine was swapping (8 GB of swap in use), which pushed both servers' kernel time to 8–10 s
  per GiB, so the numbers are void. Re-run `scratchpad/upprobe.py`-style (CL=4 and 8, RUNS=5) on a
  quiet machine.


_Updated in session-007 — 2026-11-22._

## 1.1.0 (session 015, 2026-12-07): release build, allocator, compression, index I/O

What changed, and why (measured on the reference deployment: Intel N100, 4 cores, USB HDDs):
- **Release profile** (`Cargo.toml [profile.release]`): `lto = "fat"`, `codegen-units = 1`.
  Before, `--release` used the defaults (no LTO, 16 codegen units): no inlining across crates
  (HTTP stack ↔ SQLite glue ↔ hashers). Build time in CI goes up; runtime never does.
- **mimalloc** as the global allocator (`crates/fileparty/src/main.rs`): fewer allocator locks
  between the ~30 threads, memory returned to the OS, and the static musl build no longer uses
  musl's slow malloc.
- **Response compression** (`fp-http/src/compress.rs`, tower-http gzip/br/zstd): listings,
  pages and the app's JS/CSS/wasm when ≥ 1 KiB and of known size; never file downloads (they
  carry Accept-Ranges: ranges + sendfile intact), streams or non-200s. A 10 KB listing → 2.1 KB.
  Listings of big folders were the bulk of browsing traffic and went out uncompressed.
- **Index reads through mmap** (`PRAGMA mmap_size = 256 MiB` on read-only connections): pages
  come from the page cache without a read() copy (searches scan millions of rows).
- **Rescans write nothing for unchanged folders** and skip the folder-totals recount when
  nothing changed (scan.rs; see the test with `PRAGMA data_version`).
- **Indexer politeness** (no throughput change for users, a big one for the box): SCHED_IDLE
  threads, one hash reader per spinning disk, slowed while people browse, fadvise(DONTNEED).

