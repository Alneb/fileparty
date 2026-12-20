//! Schema and migrations (`PRAGMA user_version`). Pending steps run in one write transaction.
//!
//! Compared to upstream's `up`/`mt`/`ds`/`cv` tables: files have an integer id, and tags hang off
//! that id (cascade delete) instead of a 16-char hash prefix, so a file that is not hashed yet
//! can still carry tags; folder rows carry their parent, so a listing reads its subfolders with
//! one indexed query.

use rusqlite::Connection;

const MIGRATIONS: &[&str] = &[
    // v1
    r#"
    CREATE TABLE files (
        id      INTEGER PRIMARY KEY,
        dir     TEXT    NOT NULL,          -- folder relative to the volume root, '' = root
        name    TEXT    NOT NULL,
        size    INTEGER NOT NULL,
        mtime   INTEGER NOT NULL,          -- unix seconds
        ino     INTEGER NOT NULL,
        hash    TEXT,                      -- up2k wark; NULL until hashed (phase 4)
        up_at   INTEGER,                   -- uploads only
        up_ip   TEXT,
        up_by   TEXT,
        tagged  INTEGER NOT NULL DEFAULT 0, -- 0 = media tags not read yet
        UNIQUE (dir, name)
    );
    CREATE INDEX files_name ON files(name);
    CREATE INDEX files_hash ON files(hash) WHERE hash IS NOT NULL;
    CREATE INDEX files_up_at ON files(up_at) WHERE up_at IS NOT NULL;
    CREATE INDEX files_untagged ON files(id) WHERE tagged = 0;

    CREATE TABLE tags (
        file INTEGER NOT NULL REFERENCES files(id) ON DELETE CASCADE,
        k    TEXT    NOT NULL,
        v             NOT NULL,           -- INTEGER, REAL or TEXT
        PRIMARY KEY (file, k)
    ) WITHOUT ROWID;
    CREATE INDEX tags_kv ON tags(k, v);

    CREATE TABLE dirs (
        path   TEXT    PRIMARY KEY,        -- relative to the volume root, '' = root
        parent TEXT,                       -- NULL for the root
        mtime  INTEGER NOT NULL,
        size   INTEGER NOT NULL DEFAULT 0, -- recursive bytes
        nfiles INTEGER NOT NULL DEFAULT 0  -- recursive files
    ) WITHOUT ROWID;
    CREATE INDEX dirs_parent ON dirs(parent);
    "#,
    // v2: unfinished uploads, so they resume after a restart (upstream: up2k.snap)
    r#"
    CREATE TABLE uploads (
        wark   TEXT    PRIMARY KEY,
        dir    TEXT    NOT NULL,
        name   TEXT    NOT NULL,
        tnam   TEXT    NOT NULL,          -- the .PARTIAL being written
        size   INTEGER NOT NULL,
        lmod   INTEGER NOT NULL,
        hashes TEXT    NOT NULL,          -- chunk hashes, comma-separated, in file order
        need   TEXT    NOT NULL,          -- still missing (unique, in order); may lag a little
        up_ip  TEXT    NOT NULL,
        up_by  TEXT,
        t0     INTEGER NOT NULL
    ) WITHOUT ROWID;
    "#,
    // v3: last activity of an unfinished upload, so abandoned ones expire across restarts
    r#"
    ALTER TABLE uploads ADD COLUMN poke INTEGER NOT NULL DEFAULT 0;
    "#,
    // v4: the upload replaces an existing file (renamed over it when done; no placeholder), so
    // an abandoned one must never delete what is at its name
    r#"
    ALTER TABLE uploads ADD COLUMN replaces INTEGER NOT NULL DEFAULT 0;
    "#,
    // v5: the lifetime an uploader asked for (seconds; shorter than the volume's `lifetime`,
    // which applies when NULL), on finished files and on unfinished uploads
    r#"
    ALTER TABLE files ADD COLUMN up_life INTEGER;
    ALTER TABLE uploads ADD COLUMN life INTEGER;
    "#,
    // v6: when e2v last confirmed a file's content hash (unix seconds; NULL = never), so a
    // scrub verifies the least recently checked files first (verify.rs). The partial index is
    // exactly the scrub's order over exactly the rows it can check.
    r#"
    ALTER TABLE files ADD COLUMN verified INTEGER;
    CREATE INDEX files_verified ON files(coalesce(verified, 0), id)
        WHERE hash IS NOT NULL AND size > 0;
    "#,
];

pub const VERSION: i64 = MIGRATIONS.len() as i64;

pub fn version(c: &Connection) -> rusqlite::Result<i64> {
    c.query_row("PRAGMA user_version", [], |r| r.get(0))
}

pub fn migrate(c: &mut Connection) -> rusqlite::Result<()> {
    let have = version(c)?;
    if have > VERSION {
        return Err(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_MISMATCH),
            Some(format!(
                "index schema v{have} is newer than this build (v{VERSION})"
            )),
        ));
    }
    if have == VERSION {
        return Ok(());
    }
    // Several connections open the same index at startup (the indexer, the upload registry):
    // take the write lock first, then re-read the version, so each step runs exactly once.
    let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let have = version(&tx)?;
    for (i, sql) in MIGRATIONS.iter().enumerate().skip(have as usize) {
        tx.execute_batch(sql)?;
        tx.pragma_update(None, "user_version", (i + 1) as i64)?;
        tracing::info!(to = i + 1, "index schema migrated");
    }
    tx.commit()
}
