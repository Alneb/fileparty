//! `e2v` / `e2vu` / `e2vp`: once after each start, re-read every indexed file and compare its
//! content hash with the one the index holds.
//!
//! What it finds: content that changed while size, mtime and inode stayed the same — bit rot on
//! a disk without checksums, or a tool that restores mtimes after writing. Ordinary edits change
//! the mtime and are the scanner's business, so a file whose (size, mtime, inode) moved during
//! the read is skipped, not reported.
//!
//! Upstream verifies with the volume's database locked until the pass ends. Here it is one more
//! indexer pass with the hash pass's manners: SCHED_IDLE, one reader per spinning disk, slowed
//! while people browse, paused for uploads, byte-capped batches, page cache dropped behind it,
//! so it never blocks anything else.

use std::collections::HashMap;

use cap_std::fs::Dir;
use fp_config::volflags::Verify;
use rusqlite::{Connection, params};

use crate::hash::{
    BATCH_BYTES, ContentHash, Progress, Row, cap_bytes, hash_batch, hash_threads, nohash,
};
use crate::scan::{Ctl, Job, ScanError, ScanState, ScrubRun, join, now_secs};
use fp_log::human;

/// Every hashed row of the volume, re-hashed and compared. Mismatches are logged one by one, then
/// summed up; `Update` stores the disk's hash, `Quit` ends the process (upstream `e2vp`).
pub(crate) fn verify_pass(
    ctl: &Ctl,
    job: &Job,
    c: &Connection,
    root: &Dir,
    hasher: ContentHash,
) -> Result<(), ScanError> {
    ctl.set(&job.label, |s| s.state = ScanState::Verifying);
    let (files_all, bytes_all) = c
        .query_row(
            "SELECT count(*), coalesce(sum(size), 0) FROM files WHERE hash IS NOT NULL AND size > 0",
            [],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
        )
        .map_or((0, 0), |(n, b)| (n.max(0) as u64, b.max(0) as u64));
    // this run's share of the bytes (scrub); the file count is only an estimate for the panel
    let share = u64::from(job.scrub.share.get());
    let budget = bytes_all.saturating_mul(share) / 100;
    let files_est = files_all.saturating_mul(share) / 100;
    let threads = hash_threads(job.disk);
    tracing::info!(
        "index {}: verifying {share}% of {} ({} of {}), least recently checked first, against the \
         index ({:?}; {} reader{})",
        job.label,
        if share == 100 {
            "the files"
        } else {
            "the bytes"
        },
        human::bytes(budget),
        human::bytes(bytes_all),
        job.verify,
        threads,
        if threads == 1 { "" } else { "s" }
    );
    let progress = Progress::new(ctl, "verifying", &job.label, files_est, budget);
    let t_run = std::time::Instant::now();
    // Rows checked in this run get `verified = now`, which moves them to the end of the order:
    // `< started` keeps them from coming round again, and the key (v, id) pages through the rest.
    // Strictly newer than every earlier stamp, even within the same second as the last run
    // (a restart loop, or tests): otherwise `< started` would skip the files that run checked.
    let newest: i64 = c
        .query_row(
            "SELECT coalesce(max(coalesce(verified, 0)), 0) FROM files WHERE hash IS NOT NULL AND size > 0",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0);
    let started = now_secs().max(newest + 1);
    let mut after: (i64, i64) = (-1, 0);
    let (mut checked, mut bad, mut done_bytes) = (0u64, 0u64, 0u64);
    loop {
        ctl.checkpoint()?;
        if done_bytes >= budget && checked > 0 {
            break;
        }
        let mut batch: Vec<(Row, i64)> = c
            .prepare_cached(
                "SELECT id, dir, name, size, mtime, ino, coalesce(verified, 0) AS v FROM files
                 WHERE hash IS NOT NULL AND size > 0 AND coalesce(verified, 0) < ?1
                   AND (coalesce(verified, 0), id) > (?2, ?3)
                 ORDER BY coalesce(verified, 0), id LIMIT 256",
            )?
            .query_map(params![started, after.0, after.1], |r| {
                Ok((
                    (
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                    ),
                    r.get(6)?,
                ))
            })?
            .collect::<rusqlite::Result<_>>()?;
        // at most a batch's worth, and no more than the run has left
        let mut rows: Vec<Row> = batch.iter().map(|(r, _)| r.clone()).collect();
        cap_bytes(
            &mut rows,
            BATCH_BYTES.min(budget.saturating_sub(done_bytes).max(1)),
        );
        batch.truncate(rows.len());
        let Some(&((id, ..), v)) = batch.last() else {
            break;
        };
        after = (v, id);
        let batch = rows;
        done_bytes += batch.iter().map(|r| r.3.max(0) as u64).sum::<u64>();
        // what the index says now, by id (read with the batch: an upload may rewrite a row later)
        let stored: HashMap<i64, String> = {
            let mut st = c.prepare_cached("SELECT hash FROM files WHERE id = ?1")?;
            batch
                .iter()
                .filter_map(|r| st.query_row([r.0], |x| x.get(0)).ok().map(|h| (r.0, h)))
                .collect()
        };
        let todo: Vec<_> = batch
            .into_iter()
            .filter(|(_, dir, name, ..)| !nohash(job, &join(dir, name)))
            .collect();
        let done = hash_batch(ctl, job, root, hasher, &todo, threads, &progress)?;
        let mut fixes = Vec::new();
        let mut good = Vec::new();
        for ((id, size, mtime, ino), disk) in done {
            checked += 1;
            let Some(index) = stored.get(&id) else {
                continue;
            };
            if *index == disk {
                good.push(id);
                continue;
            }
            bad += 1;
            let rel = todo
                .iter()
                .find(|r| r.0 == id)
                .map(|r| join(&r.1, &r.2))
                .unwrap_or_default();
            tracing::error!(
                "index {}: hash mismatch: /{rel} ({}): index {index}, disk {disk} — same size, \
                 mtime and inode, so the content changed underneath (bit rot, or a tool that \
                 restores mtimes)",
                job.label,
                human::bytes(size as u64)
            );
            fixes.push((id, size, mtime, ino, disk));
        }
        // Confirmed files are stamped; a mismatch only once e2vu stored the disk's hash — under
        // e2v it stays unstamped, so the next run reports it again instead of forgetting it.
        let tx = c.unchecked_transaction()?;
        {
            let mut ok = tx.prepare_cached("UPDATE files SET verified = ?1 WHERE id = ?2")?;
            for id in &good {
                ok.execute(params![started, id])?;
            }
            if job.verify == Verify::Update {
                let mut up = tx.prepare_cached(
                    "UPDATE files SET hash = ?1, verified = ?6
                     WHERE id = ?2 AND size = ?3 AND mtime = ?4 AND ino = ?5",
                )?;
                for (id, size, mtime, ino, h) in &fixes {
                    up.execute(params![h, id, size, mtime, ino, started])?;
                }
            }
        }
        tx.commit()?;
    }
    summarize(job, checked, bad);
    let (files, files_verified, oldest) = c
        .query_row(
            "SELECT count(*), count(verified), min(verified) FROM files WHERE hash IS NOT NULL AND size > 0",
            [],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, Option<i64>>(2)?)),
        )
        .unwrap_or((0, 0, None));
    let run = ScrubRun {
        at: now_secs(),
        secs: t_run.elapsed().as_secs(),
        checked,
        bytes: done_bytes,
        mismatched: bad,
    };
    ctl.set(&job.label, |s| {
        if let Some(sc) = &mut s.scrub {
            sc.last = Some(run);
            sc.files = files.max(0) as u64;
            sc.files_verified = files_verified.max(0) as u64;
            sc.oldest = oldest;
        }
    });
    Ok(())
}

/// The pass's verdict, and what the mode does with it.
fn summarize(job: &Job, checked: u64, bad: u64) {
    if bad == 0 {
        tracing::info!(
            "index {}: verified {checked} files, all match the index",
            job.label
        );
        return;
    }
    let what = format!(
        "index {}: {bad} of {checked} verified files do not match their indexed hash",
        job.label
    );
    match job.verify {
        Verify::Off | Verify::Report => {
            tracing::warn!("{what} (e2v: reported only; e2vu would store the disk's hashes)")
        }
        Verify::Update => tracing::warn!("{what}; the index now has the disk's hashes (e2vu)"),
        Verify::Quit => {
            // upstream e2vp: "panic and quit" — the admin asked for a hard stop on corruption
            tracing::error!("{what}; quitting as e2vp asks (remove e2vp to start anyway)");
            std::process::exit(1);
        }
    }
}
