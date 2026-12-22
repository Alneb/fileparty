//! What the write path records in the index: finished uploads (with their content hash, so a
//! later upload of the same bytes is a server-side copy), removed files, and unfinished uploads
//! (so they resume after a restart, like upstream's `up2k.snap`).
//!
//! Callers hold an [`crate::Indexer::busy`] guard while they change the tree, so the scanner
//! never writes back a view of a folder read before the change.

use rusqlite::{Connection, OptionalExtension, params};

use crate::scan::{no_tags, parent_of};

/// A finished file as uploads record it.
#[derive(Debug, Clone)]
pub struct FileRow<'a> {
    pub dir: &'a str,
    pub name: &'a str,
    pub size: u64,
    pub mtime: i64,
    pub ino: u64,
    /// The up2k wark (content hash), when known.
    pub hash: Option<&'a str>,
    pub up_at: i64,
    pub up_ip: &'a str,
    pub up_by: Option<&'a str>,
    /// The lifetime the uploader asked for, in seconds (the volume's `lifetime` caps it; `None`
    /// = the volume's). Only counts on a volume with a lifetime.
    pub up_life: Option<i64>,
}

/// A file the index says has some content hash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HashHit {
    pub dir: String,
    pub name: String,
    pub size: u64,
    pub mtime: i64,
    pub ino: u64,
}

/// Where files with this content hash are said to be. The caller compares size, mtime and inode
/// with the disk before trusting one (the index may lag behind an edit).
pub fn find_by_hash(c: &Connection, hash: &str) -> rusqlite::Result<Vec<HashHit>> {
    let mut st =
        c.prepare_cached("SELECT dir, name, size, mtime, ino FROM files WHERE hash = ?1")?;
    let rows = st.query_map([hash], |r| {
        Ok(HashHit {
            dir: r.get(0)?,
            name: r.get(1)?,
            size: r.get::<_, i64>(2)?.max(0) as u64,
            mtime: r.get(3)?,
            ino: r.get::<_, i64>(4)? as u64,
        })
    })?;
    rows.collect()
}

/// The index was wrong about this file's content: forget its hash (the lazy hasher redoes it).
pub fn clear_hash(c: &Connection, dir: &str, name: &str) -> rusqlite::Result<()> {
    c.execute(
        "UPDATE files SET hash = NULL, verified = NULL WHERE dir = ?1 AND name = ?2",
        params![dir, name],
    )?;
    Ok(())
}

/// Insert or replace one file's row; folder totals follow incrementally (the next scan
/// recomputes them exactly).
pub fn record_file(c: &mut Connection, f: &FileRow) -> rusqlite::Result<()> {
    let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let old: Option<(i64, i64)> = tx
        .query_row(
            "SELECT id, size FROM files WHERE dir = ?1 AND name = ?2",
            params![f.dir, f.name],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if let Some((id, _)) = old {
        tx.execute("DELETE FROM files WHERE id = ?1", [id])?;
    }
    tx.execute(
        "INSERT INTO files (dir, name, size, mtime, ino, hash, up_at, up_ip, up_by, tagged, up_life)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        params![
            f.dir,
            f.name,
            f.size as i64,
            f.mtime,
            f.ino as i64,
            f.hash,
            f.up_at,
            f.up_ip,
            f.up_by,
            no_tags(f.name),
            f.up_life,
        ],
    )?;
    let (dsize, dn) = match old {
        Some((_, sz)) => (f.size as i64 - sz, 0),
        None => (f.size as i64, 1),
    };
    bump_totals(&tx, f.dir, dsize, dn)?;
    tx.commit()
}

/// Drop one file's row (deleted, or moved away). Returns whether there was one.
pub fn forget_file(c: &mut Connection, dir: &str, name: &str) -> rusqlite::Result<bool> {
    let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let old: Option<(i64, i64)> = tx
        .query_row(
            "SELECT id, size FROM files WHERE dir = ?1 AND name = ?2",
            params![dir, name],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if let Some((id, sz)) = old {
        tx.execute("DELETE FROM files WHERE id = ?1", [id])?;
        bump_totals(&tx, dir, -sz, -1)?;
    }
    tx.commit()?;
    Ok(old.is_some())
}

/// Add to the recursive totals of `dir` and every ancestor, creating missing folder rows (with
/// mtime 0, so the next scan reads them).
fn bump_totals(c: &Connection, dir: &str, dsize: i64, dn: i64) -> rusqlite::Result<()> {
    let mut st = c.prepare_cached(
        "INSERT INTO dirs (path, parent, mtime, size, nfiles) VALUES (?1, ?2, 0, max(?3, 0), max(?4, 0))
         ON CONFLICT(path) DO UPDATE SET size = max(size + ?3, 0), nfiles = max(nfiles + ?4, 0)",
    )?;
    let mut cur = Some(dir);
    while let Some(d) = cur {
        st.execute(params![d, parent_of(d), dsize, dn])?;
        cur = parent_of(d);
    }
    Ok(())
}

/// An unfinished upload, as persisted.
#[derive(Debug, Clone, PartialEq)]
pub struct PendingRow {
    pub wark: String,
    pub dir: String,
    pub name: String,
    /// The `.PARTIAL` file being written.
    pub tnam: String,
    pub size: u64,
    pub lmod: i64,
    pub hashes: Vec<String>,
    pub need: Vec<String>,
    pub up_ip: String,
    pub up_by: Option<String>,
    pub t0: i64,
    /// Last activity (handshake or chunk), unix seconds.
    pub poke: i64,
    /// `name` is an existing file this upload replaces when it finishes (not a placeholder).
    pub replaces: bool,
    /// The lifetime the uploader asked for (seconds), carried to the finished file.
    pub life: Option<i64>,
}

pub fn save_pending(c: &Connection, p: &PendingRow) -> rusqlite::Result<()> {
    c.execute(
        "INSERT OR REPLACE INTO uploads
         (wark, dir, name, tnam, size, lmod, hashes, need, up_ip, up_by, t0, poke, replaces, life)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
        params![
            p.wark,
            p.dir,
            p.name,
            p.tnam,
            p.size as i64,
            p.lmod,
            p.hashes.join(","),
            p.need.join(","),
            p.up_ip,
            p.up_by,
            p.t0,
            p.poke,
            p.replaces,
            p.life
        ],
    )?;
    Ok(())
}

pub fn update_pending_need(
    c: &Connection,
    wark: &str,
    need: &[String],
    poke: i64,
) -> rusqlite::Result<()> {
    c.execute(
        "UPDATE uploads SET need = ?2, poke = ?3 WHERE wark = ?1",
        params![wark, need.join(","), poke],
    )?;
    Ok(())
}

pub fn drop_pending(c: &Connection, wark: &str) -> rusqlite::Result<()> {
    c.execute("DELETE FROM uploads WHERE wark = ?1", [wark])?;
    Ok(())
}

pub fn load_pending(c: &Connection) -> rusqlite::Result<Vec<PendingRow>> {
    let split = |s: String| -> Vec<String> {
        s.split(',')
            .filter(|x| !x.is_empty())
            .map(str::to_owned)
            .collect()
    };
    let mut st = c.prepare(
        "SELECT wark, dir, name, tnam, size, lmod, hashes, need, up_ip, up_by, t0, poke, replaces, life FROM uploads",
    )?;
    let rows = st.query_map([], |r| {
        Ok(PendingRow {
            wark: r.get(0)?,
            dir: r.get(1)?,
            name: r.get(2)?,
            tnam: r.get(3)?,
            size: r.get::<_, i64>(4)?.max(0) as u64,
            lmod: r.get(5)?,
            hashes: split(r.get(6)?),
            need: split(r.get(7)?),
            up_ip: r.get(8)?,
            up_by: r.get(9)?,
            t0: r.get(10)?,
            // rows from before v3 count from their start
            poke: r.get::<_, i64>(11)?.max(r.get(10)?),
            replaces: r.get(12)?,
            life: r.get(13)?,
        })
    })?;
    rows.collect()
}

/// What travels with a file when it is moved or copied to another index.
#[derive(Debug, Clone, PartialEq)]
pub struct Carried {
    pub dir: String,
    pub name: String,
    pub size: u64,
    pub mtime: i64,
    pub ino: u64,
    pub hash: Option<String>,
    pub up_at: Option<i64>,
    pub up_ip: Option<String>,
    pub up_by: Option<String>,
    pub up_life: Option<i64>,
}

fn carried(r: &rusqlite::Row) -> rusqlite::Result<Carried> {
    Ok(Carried {
        dir: r.get(0)?,
        name: r.get(1)?,
        size: r.get::<_, i64>(2)?.max(0) as u64,
        mtime: r.get(3)?,
        ino: r.get::<_, i64>(4)? as u64,
        hash: r.get(5)?,
        up_at: r.get(6)?,
        up_ip: r.get(7)?,
        up_by: r.get(8)?,
        up_life: r.get(9)?,
    })
}

const CARRIED: &str =
    "SELECT dir, name, size, mtime, ino, hash, up_at, up_ip, up_by, up_life FROM files";

/// One file's row.
pub fn get_file(c: &Connection, dir: &str, name: &str) -> rusqlite::Result<Option<Carried>> {
    c.query_row(
        &format!("{CARRIED} WHERE dir = ?1 AND name = ?2"),
        params![dir, name],
        carried,
    )
    .optional()
}

/// Every file row at or below folder `rel`.
pub fn get_subtree(c: &Connection, rel: &str) -> rusqlite::Result<Vec<Carried>> {
    debug_assert!(
        !rel.is_empty(),
        "never the volume root (see scan::delete_subtree)"
    );
    let mut st = c.prepare(&format!(
        "{CARRIED} WHERE dir = ?1 OR (dir >= ?2 AND dir < ?3)"
    ))?;
    let rows = st.query_map(params![rel, format!("{rel}/"), format!("{rel}0")], carried)?;
    rows.collect()
}

/// Insert carried rows (moved or copied in), with their folder totals.
pub fn put_rows(c: &mut Connection, rows: &[Carried]) -> rusqlite::Result<()> {
    let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    {
        let mut old = tx.prepare_cached("SELECT size FROM files WHERE dir = ?1 AND name = ?2")?;
        let mut ins = tx.prepare_cached(
            "INSERT OR REPLACE INTO files (dir, name, size, mtime, ino, hash, up_at, up_ip, up_by, tagged, up_life)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        )?;
        for r in rows {
            // INSERT OR REPLACE drops a row already there without touching the totals.
            let prev: Option<i64> = old
                .query_row(params![r.dir, r.name], |x| x.get(0))
                .optional()?;
            if let Some(prev) = prev {
                bump_totals(&tx, &r.dir, -prev, -1)?;
            }
            ins.execute(params![
                r.dir,
                r.name,
                r.size as i64,
                r.mtime,
                r.ino as i64,
                r.hash,
                r.up_at,
                r.up_ip,
                r.up_by,
                no_tags(&r.name),
                r.up_life,
            ])?;
            bump_totals(&tx, &r.dir, r.size as i64, 1)?;
        }
    }
    tx.commit()
}

/// Drop folder `rel` and everything below it (deleted, or moved to another index).
pub fn forget_subtree(c: &mut Connection, rel: &str) -> rusqlite::Result<()> {
    debug_assert!(
        !rel.is_empty(),
        "never the volume root (see scan::delete_subtree)"
    );
    let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let (size, n): (i64, i64) = tx.query_row(
        "SELECT coalesce(sum(size), 0), count(*) FROM files WHERE dir = ?1 OR (dir >= ?2 AND dir < ?3)",
        params![rel, format!("{rel}/"), format!("{rel}0")],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    crate::scan::delete_subtree(&tx, rel)?;
    if let Some(p) = parent_of(rel) {
        bump_totals(&tx, p, -size, -n)?;
    }
    tx.commit()
}

/// A file renamed or moved within one index (its row, hash and tags stay).
pub fn move_file(c: &mut Connection, from: (&str, &str), to: (&str, &str)) -> rusqlite::Result<()> {
    let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    // A row already at the target is replaced by this move: take its size and count out of the
    // folder totals first, or they stay inflated until a full rescan.
    let old: Option<i64> = tx
        .query_row(
            "SELECT size FROM files WHERE dir = ?1 AND name = ?2",
            params![to.0, to.1],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(old) = old {
        bump_totals(&tx, to.0, -old, -1)?;
    }
    tx.execute(
        "DELETE FROM files WHERE dir = ?1 AND name = ?2",
        params![to.0, to.1],
    )?;
    let size: Option<i64> = tx
        .query_row(
            "SELECT size FROM files WHERE dir = ?1 AND name = ?2",
            params![from.0, from.1],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(size) = size {
        tx.execute(
            "UPDATE files SET dir = ?3, name = ?4 WHERE dir = ?1 AND name = ?2",
            params![from.0, from.1, to.0, to.1],
        )?;
        bump_totals(&tx, from.0, -size, -1)?;
        bump_totals(&tx, to.0, size, 1)?;
    }
    tx.commit()
}

/// A folder renamed or moved within one index: every row below it follows.
pub fn move_subtree(c: &mut Connection, from: &str, to: &str) -> rusqlite::Result<()> {
    debug_assert!(!from.is_empty() && !to.is_empty(), "never the volume root");
    let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let (lo, hi) = (format!("{from}/"), format!("{from}0"));
    let (size, n): (i64, i64) = tx.query_row(
        "SELECT coalesce(sum(size), 0), count(*) FROM files WHERE dir = ?1 OR (dir >= ?2 AND dir < ?3)",
        params![from, lo, hi],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    // stale rows at the target (it did not exist on disk) go first
    crate::scan::delete_subtree(&tx, to)?;
    // SQLite's substr counts characters, not bytes: a non-ASCII folder name would otherwise
    // truncate the remainder and merge unrelated rows.
    let plen = from.chars().count() as i64;
    tx.execute(
        "UPDATE files SET dir = ?4 || substr(dir, ?5 + 1) WHERE dir = ?1 OR (dir >= ?2 AND dir < ?3)",
        params![from, lo, hi, to, plen],
    )?;
    tx.execute(
        "UPDATE dirs SET parent = ?4 || substr(parent, ?5 + 1) WHERE parent = ?1 OR (parent >= ?2 AND parent < ?3)",
        params![from, lo, hi, to, plen],
    )?;
    tx.execute(
        "UPDATE dirs SET path = ?4 || substr(path, ?5 + 1) WHERE path = ?1 OR (path >= ?2 AND path < ?3)",
        params![from, lo, hi, to, plen],
    )?;
    tx.execute(
        "UPDATE dirs SET parent = ?2 WHERE path = ?1",
        params![to, parent_of(to)],
    )?;
    if let Some(p) = parent_of(from) {
        bump_totals(&tx, p, -size, -n)?;
    }
    if let Some(p) = parent_of(to) {
        bump_totals(&tx, p, size, n)?;
    }
    tx.commit()
}

/// A recent upload, for `?ups` (the caller's own) and `?ru` (everyone's).
#[derive(Debug, Clone, PartialEq)]
pub struct RecentUpload {
    pub dir: String,
    pub name: String,
    pub size: u64,
    pub at: i64,
    pub ip: String,
    pub by: Option<String>,
}

/// Uploads since `since`, newest first, optionally only by this IP and/or account
/// (`by == None` matches anonymous uploads).
pub fn recent_uploads(
    c: &Connection,
    since: i64,
    ip: Option<&str>,
    by: Option<Option<&str>>,
    limit: usize,
) -> rusqlite::Result<Vec<RecentUpload>> {
    let mut st = c.prepare_cached(
        "SELECT dir, name, size, up_at, up_ip, up_by FROM files
         WHERE up_at IS NOT NULL AND up_at > ?1
           AND (?2 IS NULL OR up_ip = ?2)
           AND (?3 = 0 OR up_by IS ?4)
         ORDER BY up_at DESC LIMIT ?5",
    )?;
    let (by_on, by_v) = match by {
        Some(v) => (1, v),
        None => (0, None),
    };
    let rows = st.query_map(params![since, ip, by_on, by_v, limit as i64], |r| {
        Ok(RecentUpload {
            dir: r.get(0)?,
            name: r.get(1)?,
            size: r.get::<_, i64>(2)?.max(0) as u64,
            at: r.get(3)?,
            ip: r.get::<_, Option<String>>(4)?.unwrap_or_default(),
            by: r.get(5)?,
        })
    })?;
    rows.collect()
}

/// Uploads whose lifetime is over at `now` on a volume with `lifetime` seconds (each file's own,
/// shorter one counts when it asked for one), oldest first, at most `limit`: `(dir, name)`.
/// Files the scanner found (no `up_at`) never expire.
pub fn expired_uploads(
    c: &Connection,
    lifetime: i64,
    now: i64,
    limit: usize,
) -> rusqlite::Result<Vec<(String, String)>> {
    let mut st = c.prepare_cached(
        "SELECT dir, name FROM files
         WHERE up_at IS NOT NULL AND up_at < ?2 - min(?1, coalesce(up_life, ?1))
         ORDER BY up_at LIMIT ?3",
    )?;
    let rows = st.query_map(params![lifetime, now, limit as i64], |r| {
        Ok((r.get(0)?, r.get(1)?))
    })?;
    rows.collect()
}

/// When the next upload expires (unix seconds) on a volume with `lifetime` seconds.
pub fn next_expiry(c: &Connection, lifetime: i64) -> rusqlite::Result<Option<i64>> {
    c.query_row(
        "SELECT min(up_at + min(?1, coalesce(up_life, ?1))) FROM files WHERE up_at IS NOT NULL",
        [lifetime],
        |r| r.get(0),
    )
}
