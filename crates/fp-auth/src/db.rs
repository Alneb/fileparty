//! The one way fp-auth opens its SQLite files (API tokens, login sessions): both hold
//! credential hashes, so both get the same treatment — the folder made if missing (`hist` may
//! not exist yet on a fresh install; the indexer makes it later) and owner-only, the file
//! owner-only, WAL so readers never wait for the occasional write.

use std::path::Path;

use rusqlite::Connection;

/// Open (or create) `path` and run `schema` (idempotent `CREATE … IF NOT EXISTS`).
pub(crate) fn open_private(path: &Path, schema: &str) -> Result<Connection, rusqlite::Error> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        use std::os::unix::fs::DirBuilderExt;
        let _ = std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir);
    }
    // SQLite creates `-wal`/`-shm` beside the database with the database's mode. Create the
    // file 0600 first, or a fresh `hist` under umask 022 leaves the sidecars readable until
    // the chmod below (after WAL was enabled).
    {
        use std::os::unix::fs::OpenOptionsExt;
        let _ = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path);
    }
    let c = Connection::open(path)?;
    // NORMAL is durable at every checkpoint and never corrupts under WAL; a crash may lose the
    // last few writes, which for these tables means a `last_used` a minute old.
    c.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;")?;
    c.execute_batch(schema)?;
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(c)
}

/// Seconds since the epoch: what the tables store (comparable across restarts, unlike
/// `Instant`).
pub(crate) fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}
