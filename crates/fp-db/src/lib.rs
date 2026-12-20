//! fp-db: the per-volume file index (SQLite, WAL), its background scanner and media tagger,
//! and search.
//!
//! One database per volume root (`fileparty-index.db`, never upstream's `up2k.db`, so both servers can
//! share a `hist` folder during the side-by-side deploy). Volumes are independent: a missing disk
//! or a corrupt index affects only its own volume, and indexers on different disks never contend
//! for one SQLite writer lock.
//!
//! The scanner never takes a lock an upload needs (the design goal "indexing never blocks
//! uploads", docs/ARCHITECTURE.md): it writes in short per-folder transactions, runs at idle I/O priority,
//! and pauses while uploads are active ([`Indexer::busy`]). Readers (listings, search) open their
//! own read-only connections; WAL lets them run beside the writer.

mod dedupe;
mod disk;
mod fts;
mod hash;
mod query;
pub mod read_pool;
mod scan;
mod schema;
mod search;
pub mod shares;
mod tags;
pub mod uploads;
mod verify;

use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags};

pub use dedupe::DedupeResult;
pub use hash::ContentHash;
pub use query::{Query, QueryError};
pub use scan::{
    BusyGuard, Duplicates, HashProgress, Indexer, ScanState, ScrubRun, ScrubStatus, VolStatus,
};
pub use search::{Hit, MAX_HITS, SearchError, SearchResult, order_tags, search, search_hash};
pub use tags::{TagValue, parse_ffprobe};

/// The index file inside a volume's hist folder.
pub const DB_NAME: &str = "fileparty-index.db";

pub use fp_vfs::hist_dir;

/// The index file of a VFS volume.
pub fn vol_db_path(vol: &fp_vfs::Volume) -> PathBuf {
    vol.hist.join(DB_NAME)
}

fn pragmas(c: &Connection, busy: std::time::Duration) -> rusqlite::Result<()> {
    c.busy_timeout(busy)?;
    c.pragma_update(None, "foreign_keys", true)?;
    Ok(())
}

/// Open (creating and migrating) the index for writing. Used by the scanner and the write path.
pub fn open_rw(path: &Path) -> rusqlite::Result<Connection> {
    let mut c = open_plain(path)?;
    schema::migrate(&mut c)?;
    Ok(c)
}

/// A read-write WAL connection with our pragmas, no schema (the share database has its own).
pub(crate) fn open_plain(path: &Path) -> rusqlite::Result<Connection> {
    create_private(path);
    let c = Connection::open(path)?;
    // before anything that locks: concurrent openers at startup wait instead of failing
    c.busy_timeout(std::time::Duration::from_secs(5))?;
    set_wal(&c)?;
    c.pragma_update(None, "synchronous", "normal")?;
    pragmas(&c, std::time::Duration::from_secs(5))?;
    Ok(c)
}

/// Create `path` empty and owner-only (0600) if it does not exist yet; SQLite takes an empty
/// file as a new database. The share database holds every share's key (the secret in its URL)
/// and the index holds uploader IPs and names, while SQLite on its own creates files 0644, so
/// every local account could read them. SQLite gives `-wal`/`-shm` the main file's mode, so
/// those follow. An existing file keeps its mode; failures are left to `Connection::open`.
fn create_private(path: &Path) {
    use std::os::unix::fs::OpenOptionsExt;
    let _ = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path);
}

/// Switch to WAL (persistent: a no-op once the file is WAL). The switch needs the exclusive
/// lock and SQLite answers "busy" at once instead of waiting (lock upgrade), so two openers of
/// a fresh index retry here.
fn set_wal(c: &Connection) -> rusqlite::Result<()> {
    let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let mode: rusqlite::Result<String> = c.query_row("PRAGMA journal_mode", [], |r| r.get(0));
        if mode.as_deref().is_ok_and(|m| m.eq_ignore_ascii_case("wal")) {
            return Ok(());
        }
        match c.pragma_update(None, "journal_mode", "wal") {
            Ok(()) => return Ok(()),
            Err(e)
                if e.sqlite_error_code() == Some(rusqlite::ErrorCode::DatabaseBusy)
                    && std::time::Instant::now() < end =>
            {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            Err(e) => return Err(e),
        }
    }
}

/// Open an existing index read-only; `None` when there is none yet (not indexed, or indexing
/// off), or when it cannot be read right now (logged: a listing or search then goes without
/// this volume's index rather than waiting). Never creates files.
///
/// Readers wait at most 1 s for a lock. In WAL mode they should never have to, but one search
/// during the first real-data run took 5 s, the full busy timeout of the time; it did not recur
/// in 600+ probes, so the bound stays as a guard.
pub fn open_ro(path: &Path) -> Option<Connection> {
    if !path.is_file() {
        return None;
    }
    let open = || -> rusqlite::Result<Option<Connection>> {
        let c = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        pragmas(&c, std::time::Duration::from_secs(1))?;
        // Reads through mmap: pages come straight from the kernel's page cache instead of being
        // copied by read() into SQLite's own cache (searches scan millions of rows). Read-only
        // connections only; the mapping is shared memory, not counted twice.
        c.pragma_update(None, "mmap_size", 256i64 << 20)?;
        // An index written by a newer build is not read (its meaning may differ).
        Ok((schema::version(&c)? == schema::VERSION).then_some(c))
    };
    match open() {
        Ok(c) => c,
        Err(e) => {
            tracing::warn!(path = %path.display(), "index not readable now: {e}");
            None
        }
    }
}

/// Index data for one folder listing (`?ls`): media tags of its files, and recursive size and
/// file count of its subfolders. One query each, not one per entry.
#[derive(Debug, Default)]
pub struct DirInfo {
    pub file_tags: std::collections::HashMap<String, Vec<(String, TagValue)>>,
    /// name → (recursive bytes, recursive files)
    pub subdirs: std::collections::HashMap<String, (u64, u64)>,
}

/// `rel`: the folder relative to the volume root (`""` for the root).
pub fn dir_info(c: &Connection, rel: &str) -> rusqlite::Result<DirInfo> {
    let mut out = DirInfo::default();
    let mut st = c.prepare_cached(
        "SELECT f.name, t.k, t.v FROM files f JOIN tags t ON t.file = f.id WHERE f.dir = ?1",
    )?;
    let rows = st.query_map([rel], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            TagValue::from_sql(r.get_ref(2)?),
        ))
    })?;
    for row in rows {
        let (name, k, v) = row?;
        if let Some(v) = v {
            out.file_tags.entry(name).or_default().push((k, v));
        }
    }
    let mut st =
        c.prepare_cached("SELECT path, size, nfiles FROM dirs WHERE parent = ?1 AND path != ''")?;
    let rows = st.query_map([rel], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, i64>(2)?,
        ))
    })?;
    for row in rows {
        let (path, size, n) = row?;
        let name = path.rsplit('/').next().unwrap_or(&path).to_owned();
        out.subdirs
            .insert(name, (size.max(0) as u64, n.max(0) as u64));
    }
    Ok(out)
}

/// Recursive (bytes, files) of a whole volume, for its mount point in a parent's listing.
pub fn root_totals(c: &Connection) -> rusqlite::Result<Option<(u64, u64)>> {
    use rusqlite::OptionalExtension;
    c.query_row("SELECT size, nfiles FROM dirs WHERE path = ''", [], |r| {
        Ok((
            r.get::<_, i64>(0)?.max(0) as u64,
            r.get::<_, i64>(1)?.max(0) as u64,
        ))
    })
    .optional()
}

#[cfg(test)]
mod shares_tests;
#[cfg(test)]
mod tests;
