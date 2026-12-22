//! The trigram name index (`files_fts`, schema v7): filling it for rows that predate it, and
//! whether a search may use it.
//!
//! The index is only ever a pre-filter: a search still checks `f.name LIKE` exactly, so a
//! stale or extra entry can cost a row lookup but never change a result. It is used only once
//! filled, because until then it would miss the older rows.

use rusqlite::{Connection, OptionalExtension as _};

use crate::scan::{Ctl, Job, ScanError};

/// Rows per transaction: small, so an upload waiting on the write lock waits briefly.
const BATCH: i64 = 2000;

/// May a search use the name index on this connection's volume?
pub fn ready(c: &Connection) -> bool {
    c.query_row("SELECT done >= upto FROM files_fts_fill", [], |r| {
        r.get::<_, bool>(0)
    })
    .optional()
    .ok()
    .flatten()
    .unwrap_or(false)
}

/// Index the names of rows that predate the index, oldest first, a batch per transaction.
pub fn fill_pass(ctl: &Ctl, job: &Job, c: &Connection) -> Result<(), ScanError> {
    let Some(left) = left(c)? else {
        return Ok(());
    };
    tracing::info!(
        "index {}: building the name index ({left} rows to go)",
        job.label
    );
    let t0 = std::time::Instant::now();
    loop {
        ctl.checkpoint()?;
        if !fill_batch(c, BATCH)? {
            break;
        }
    }
    tracing::info!(
        "index {}: name index built in {} s",
        job.label,
        t0.elapsed().as_secs()
    );
    Ok(())
}

/// Rows still to index, or `None` when the index is complete (or absent).
fn left(c: &Connection) -> rusqlite::Result<Option<i64>> {
    Ok(
        c.query_row("SELECT upto - done FROM files_fts_fill", [], |r| {
            r.get::<_, i64>(0)
        })
        .optional()?
        .filter(|n| *n > 0),
    )
}

/// Index the next `n` ids of the pre-existing rows in one transaction; `false` once complete.
pub(crate) fn fill_batch(c: &Connection, n: i64) -> rusqlite::Result<bool> {
    let tx = c.unchecked_transaction()?;
    let Some((upto, done)) = tx
        .query_row("SELECT upto, done FROM files_fts_fill", [], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
        })
        .optional()?
        .filter(|(upto, done)| done < upto)
    else {
        return Ok(false);
    };
    let to = (done + n).min(upto);
    // rows a trigger already indexed (renamed or re-inserted meanwhile) are skipped
    tx.execute(
        "INSERT INTO files_fts(rowid, name)
         SELECT id, name FROM files WHERE id > ?1 AND id <= ?2
           AND id NOT IN (SELECT rowid FROM files_fts WHERE rowid > ?1 AND rowid <= ?2)",
        [done, to],
    )?;
    tx.execute("UPDATE files_fts_fill SET done = ?1", [to])?;
    tx.commit()?;
    Ok(to < upto)
}
