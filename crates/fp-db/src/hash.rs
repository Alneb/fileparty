//! The lazy content hasher: after a scan (and the tag pass), files the index has no content hash
//! for are read and hashed, so up2k can dedup against them and the uploader's hash search finds
//! them. Scans themselves stay metadata-only (upstream hashes during the scan, which is what made
//! a first scan of a media disk take hours and block handshakes).
//!
//! - It runs beside the disk's index thread on a few workers (nice 19, I/O class idle, as many as
//!   upstream's `--hash-mt`), and pauses between reads while uploads hold
//!   [`crate::Indexer::busy`] guards. Hashes are written one transaction per batch of rows.
//! - Files matching a volume's `nohash` (against the absolute path, as upstream) are never read.
//! - A hash is written only if the file still has the size, mtime and inode of its row, before
//!   and after reading, and only if no hash appeared meanwhile (an upload's): never a hash for
//!   content the row does not describe.
//! - The algorithm (up2k's wark) is injected by the caller: this crate does not know up2k.

use std::io::{self, Read};
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::Instant;

use cap_std::fs::{Dir, MetadataExt as _};
use rusqlite::{Connection, params};

use crate::disk::DiskKind;
use crate::scan::{Ctl, HashProgress, Job, NOTE, ScanError, ScanState, join};
use fp_log::human;

/// Files this big are named when their hashing starts (one can take minutes).
const BIG: u64 = 1 << 30;
/// Bytes hashed per batch (one commit) at most; see `hash_pass`.
pub(crate) const BATCH_BYTES: u64 = 4 << 30;

/// How far a hash pass is, said every [`NOTE`] by whichever worker finishes a file then.
pub(crate) struct Progress<'a> {
    ctl: &'a Ctl,
    /// "hashing" / "verifying", for the log.
    verb: &'static str,
    started: i64,
    label: &'a str,
    files_total: u64,
    bytes_total: u64,
    files: AtomicU64,
    bytes: AtomicU64,
    t0: Instant,
    noted: Mutex<Instant>,
}

impl<'a> Progress<'a> {
    pub(crate) fn new(
        ctl: &'a Ctl,
        verb: &'static str,
        label: &'a str,
        files_total: u64,
        bytes_total: u64,
    ) -> Progress<'a> {
        let t0 = Instant::now();
        Progress {
            ctl,
            verb,
            started: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs() as i64),
            label,
            files_total,
            bytes_total,
            files: AtomicU64::new(0),
            bytes: AtomicU64::new(0),
            t0,
            noted: Mutex::new(t0),
        }
    }

    /// The pass's numbers into the volume's status (the control panel reads them).
    fn publish(&self, files: u64, bytes: u64) {
        let rate = (bytes as f64 / self.t0.elapsed().as_secs_f64().max(0.001)) as u64;
        let eta = (rate > 0 && bytes > 0).then(|| self.bytes_total.saturating_sub(bytes) / rate);
        let p = HashProgress {
            files_done: files,
            files_total: self.files_total,
            bytes_done: bytes,
            bytes_total: self.bytes_total,
            rate,
            eta_secs: eta,
            started: self.started,
        };
        self.ctl.set(self.label, |s| s.hashing = Some(p));
    }

    pub(crate) fn done(&self, size: u64) {
        let files = self.files.fetch_add(1, Ordering::Relaxed) + 1;
        let bytes = self.bytes.fetch_add(size, Ordering::Relaxed) + size;
        self.publish(files, bytes);
        let Ok(mut noted) = self.noted.try_lock() else {
            return;
        };
        if noted.elapsed() < NOTE {
            return;
        }
        *noted = Instant::now();
        let el = self.t0.elapsed();
        let pct = if self.bytes_total > 0 {
            bytes as f64 * 100.0 / self.bytes_total as f64
        } else {
            100.0
        };
        let rate = bytes as f64 / el.as_secs_f64().max(0.001);
        let left = if rate > 0.0 && bytes > 0 {
            let secs = self.bytes_total.saturating_sub(bytes) as f64 / rate;
            format!(
                ", about {} left",
                human::duration(std::time::Duration::from_secs_f64(secs))
            )
        } else {
            String::new()
        };
        tracing::info!(
            "index {}: {}, {files} of {} files, {} of {} ({pct:.0}%), {}{left}",
            self.label,
            self.verb,
            self.files_total,
            human::bytes(bytes),
            human::bytes(self.bytes_total),
            human::speed(bytes, el).unwrap_or_else(|| "-".into()),
        );
    }
}

/// Content hash of `size` bytes read from the reader (the up2k wark, from `fp-up2k`).
pub type ContentHash = fn(&mut dyn Read, u64) -> io::Result<String>;

/// Check for uploads (pause) or a stop this often while reading one file.
const PAUSE_EVERY: u64 = 8 << 20;

/// Read size per file; small files get a buffer their own size, not a megabyte each.
const READ_BUF: usize = 1 << 20;

/// A reader that pauses at checkpoints while uploads run, and fails once the indexer stops.
struct Pausing<'a, R> {
    inner: R,
    ctl: &'a Ctl,
    since: u64,
}

impl<R: Read> Read for Pausing<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.since >= PAUSE_EVERY {
            self.since = 0;
            self.ctl
                .checkpoint()
                .map_err(|_| io::Error::new(io::ErrorKind::Interrupted, "indexer stopping"))?;
        }
        let n = self.inner.read(buf)?;
        self.since += n as u64;
        Ok(n)
    }
}

/// (size, mtime, inode) as the index stores them.
fn stamp(m: &cap_std::fs::Metadata) -> (i64, i64, i64) {
    (m.len() as i64, m.mtime(), m.ino() as i64)
}

fn unhashed(c: &Connection) -> u64 {
    c.query_row(
        "SELECT count(*) FROM files WHERE hash IS NULL AND size > 0",
        [],
        |r| r.get::<_, i64>(0),
    )
    .map_or(0, |n| n.max(0) as u64)
}

/// Files read and hashed at once on one disk. Solid-state: as upstream's `--hash-mt` default
/// (one core is the limit for small files, 4-5 saturate an NVMe disk; more only steal from
/// uploads). Spinning or unknown: one — parallel readers make an HDD seek between files, which
/// slows the hash itself and makes every listing wait behind it (disk.rs).
pub(crate) fn hash_threads(disk: DiskKind) -> usize {
    match disk {
        DiskKind::Solid => {
            let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
            cores.min(if cores > 8 { 5 } else { 4 })
        }
        DiskKind::Spinning | DiskKind::Unknown => 1,
    }
}

/// An index row waiting for its content hash: (id, dir, name, size, mtime, ino).
pub(crate) type Row = (i64, String, String, i64, i64, i64);

/// One file hashed: the row's (id, size, mtime, ino) and its hash.
pub(crate) type Hashed = ((i64, i64, i64, i64), String);

/// The next rows after id `last` matching `which` (a fixed SQL condition), at most 256 and at
/// most [`BATCH_BYTES`] together (at least one, so a huge file still progresses). The cap keeps
/// a batch of 256 films (~1 TB) from being read before its commit — lost on a restart, and
/// rows that changed meanwhile were still read. The rest come back in the next call.
pub(crate) fn next_batch(
    c: &Connection,
    which: &'static str,
    last: i64,
) -> rusqlite::Result<Vec<Row>> {
    let sql = format!(
        "SELECT id, dir, name, size, mtime, ino FROM files
         WHERE {which} AND size > 0 AND id > ?1 ORDER BY id LIMIT 256"
    );
    let mut batch: Vec<Row> = c
        .prepare_cached(&sql)?
        .query_map([last], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
            ))
        })?
        .collect::<rusqlite::Result<_>>()?;
    cap_bytes(&mut batch, BATCH_BYTES);
    Ok(batch)
}

/// Keep the leading rows of `rows` that fit in `cap` bytes together — at least one, so a file
/// bigger than the cap still progresses.
pub(crate) fn cap_bytes(rows: &mut Vec<Row>, cap: u64) {
    let mut sum = 0u64;
    let keep = rows
        .iter()
        .take_while(|r| {
            sum += r.3.max(0) as u64;
            sum <= cap
        })
        .count()
        .max(1);
    rows.truncate(keep);
}

pub(crate) fn hash_pass(
    ctl: &Ctl,
    job: &Job,
    c: &Connection,
    root: &Dir,
    hasher: ContentHash,
) -> Result<(), ScanError> {
    ctl.set(&job.label, |s| {
        s.state = ScanState::Hashing;
        s.unhashed = unhashed(c);
    });
    let threads = hash_threads(job.disk);
    let (files_total, bytes_total) = c
        .query_row(
            "SELECT count(*), coalesce(sum(size), 0) FROM files WHERE hash IS NULL AND size > 0",
            [],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
        )
        .map_or((0, 0), |(n, b)| (n.max(0) as u64, b.max(0) as u64));
    if files_total > 0 {
        tracing::info!(
            "index {}: hashing the contents of {files_total} files ({}) on {threads} threads ({})",
            job.label,
            human::bytes(bytes_total),
            job.disk.describe()
        );
    }
    let progress = Progress::new(ctl, "hashing", &job.label, files_total, bytes_total);
    let t0 = progress.t0;
    let mut last = 0i64;
    let (mut hashed, mut bytes, mut skipped) = (0u64, 0u64, 0u64);
    // Counted once: a full-table count after every 256-row batch made hashing quadratic.
    let mut left = unhashed(c);
    loop {
        ctl.checkpoint()?;
        let batch = next_batch(c, "hash IS NULL", last)?;
        let Some(&(max, ..)) = batch.last() else {
            break;
        };
        last = max;
        let (todo, skip): (Vec<Row>, Vec<Row>) = batch
            .into_iter()
            .partition(|(_, dir, name, ..)| !nohash(job, &join(dir, name)));
        skipped += skip.len() as u64;
        for (.., size, _, _) in &skip {
            progress.done(*size as u64);
        }
        let done = hash_batch(ctl, job, root, hasher, &todo, threads, &progress)?;
        // one transaction per batch: a commit per file cost more than hashing a small one
        let tx = c.unchecked_transaction()?;
        {
            let mut up = tx.prepare_cached(
                "UPDATE files SET hash = ?1
                 WHERE id = ?2 AND size = ?3 AND mtime = ?4 AND ino = ?5 AND hash IS NULL",
            )?;
            for ((id, size, mtime, ino), h) in &done {
                up.execute(params![h, id, size, mtime, ino])?;
                bytes += *size as u64;
            }
        }
        tx.commit()?;
        hashed += done.len() as u64;
        left = left.saturating_sub(done.len() as u64);
        ctl.set(&job.label, |s| s.unhashed = left);
    }
    // files `nohash` keeps unread are not work left
    ctl.set(&job.label, |s| s.unhashed = left.saturating_sub(skipped));
    if hashed + skipped > 0 {
        let el = t0.elapsed();
        tracing::info!(
            "index {}: contents hashed, {hashed} files, {} in {}{}{}",
            job.label,
            human::bytes(bytes),
            human::duration(el),
            human::speed(bytes, el)
                .map(|s| format!(" ({s})"))
                .unwrap_or_default(),
            if skipped > 0 {
                format!("; {skipped} left unread (nohash)")
            } else {
                String::new()
            }
        );
    }
    Ok(())
}

/// `nohash` matches the absolute path, as upstream.
pub(crate) fn nohash(job: &Job, rel: &str) -> bool {
    if job.nohash.is_empty() {
        return false;
    }
    let abs = Path::new(&job.root).join(rel);
    let abs = abs.to_string_lossy();
    job.nohash.iter().any(|p| p.0.is_match(&abs))
}

/// Hashes the rows on `threads` workers (each at the indexer's low priority), pausing while
/// uploads run. Rows whose file is gone, changed or unreadable are left out.
pub(crate) fn hash_batch(
    ctl: &Ctl,
    job: &Job,
    root: &Dir,
    hasher: ContentHash,
    rows: &[Row],
    threads: usize,
    progress: &Progress,
) -> Result<Vec<Hashed>, ScanError> {
    let next = AtomicUsize::new(0);
    let worker = || -> Result<Vec<Hashed>, ScanError> {
        crate::scan::lower_priority();
        let mut out = Vec::new();
        loop {
            let Some(row) = rows.get(next.fetch_add(1, Ordering::Relaxed)) else {
                return Ok(out);
            };
            ctl.checkpoint()?;
            if row.3 as u64 >= BIG {
                tracing::info!(
                    "index {}: hashing {} ({})",
                    job.label,
                    join(&row.1, &row.2),
                    human::bytes(row.3 as u64)
                );
            }
            if let Some(h) = hash_one(ctl, job, root, hasher, row)? {
                out.push(h);
            }
            progress.done(row.3 as u64);
        }
    };
    let n = threads.min(rows.len());
    if n <= 1 {
        return worker();
    }
    std::thread::scope(|s| {
        let handles: Vec<_> = (0..n).map(|_| s.spawn(worker)).collect();
        let mut all = Vec::with_capacity(rows.len());
        for h in handles {
            all.extend(h.join().expect("hash worker panicked")?);
        }
        Ok(all)
    })
}

/// One file: hashed only if it still has the row's size, mtime and inode before and after.
fn hash_one(
    ctl: &Ctl,
    job: &Job,
    root: &Dir,
    hasher: ContentHash,
    (id, dir, name, size, mtime, ino): &Row,
) -> Result<Option<Hashed>, ScanError> {
    let rel = join(dir, name);
    let Ok(f) = root.open(&rel) else {
        return Ok(None); // vanished or unreadable: the next scan sorts it out
    };
    let row = (*size, *mtime, *ino);
    if f.metadata().map(|m| stamp(&m)).ok() != Some(row) {
        return Ok(None); // changed since the scan: rehashed after the next one
    }
    let mut rd = Pausing {
        inner: io::BufReader::with_capacity(READ_BUF.min(*size as usize).max(4096), &f),
        ctl,
        since: 0,
    };
    let h = match hasher(&mut rd, *size as u64) {
        Ok(h) => h,
        Err(e) if e.kind() == io::ErrorKind::Interrupted => return Err(ScanError::Stopped),
        Err(e) => {
            tracing::debug!(vol = job.label, rel, "index: not hashed: {e}");
            return Ok(None);
        }
    };
    // Done with these pages: a hash pass streams terabytes through the page cache, which would
    // otherwise push out what makes browsing fast (cached folders, recently viewed files).
    // Advisory only — a failure changes nothing but the cache.
    let _ = rustix::fs::fadvise(&f, 0, None, rustix::fs::Advice::DontNeed);
    if f.metadata().map(|m| stamp(&m)).ok() != Some(row) {
        return Ok(None); // written to while we read
    }
    Ok(Some(((*id, *size, *mtime, *ino), h)))
}
