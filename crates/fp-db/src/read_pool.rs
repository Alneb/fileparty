//! Reused read-only connections to the volume indexes, for listings and searches.
//!
//! Opening one costs a file open, the WAL shared-memory mapping, the pragmas, the schema parse and
//! the version check: more than a small listing's own query. So readers check a connection out of a
//! per-path pool and give it back on drop. A pooled connection is only reused while the path still
//! names the same file (device + inode): an index rebuilt or deleted underneath gets new
//! connections, never a stale one. Per-use state (the progress handler that enforces a search
//! deadline) is cleared before a connection goes back.

use std::collections::HashMap;
use std::ops::{Deref, DerefMut};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

use rusqlite::Connection;

/// Idle connections kept per index; more readers than this at once open extra ones. Four cover
/// a page of thumbnails plus a listing in flight; each kept one costs a file descriptor and a
/// WAL mapping (its page cache is freed on return, see `Drop`).
const KEEP: usize = 4;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct FileId {
    dev: u64,
    ino: u64,
}

impl FileId {
    fn of(path: &Path) -> Option<FileId> {
        let m = std::fs::metadata(path).ok().filter(|m| m.is_file())?;
        Some(FileId {
            dev: m.dev(),
            ino: m.ino(),
        })
    }
}

/// Idle connections per index path, each with the file it was opened on.
type Idle = HashMap<PathBuf, Vec<(FileId, Connection)>>;

static IDLE: LazyLock<Mutex<Idle>> = LazyLock::new(Default::default);

/// A read-only connection to one index; back to the pool when dropped.
pub struct ReadConn {
    conn: Option<Connection>,
    path: PathBuf,
    id: FileId,
}

impl Deref for ReadConn {
    type Target = Connection;
    fn deref(&self) -> &Connection {
        self.conn.as_ref().expect("present until drop")
    }
}

impl DerefMut for ReadConn {
    fn deref_mut(&mut self) -> &mut Connection {
        self.conn.as_mut().expect("present until drop")
    }
}

impl Drop for ReadConn {
    fn drop(&mut self) {
        let Some(mut conn) = self.conn.take() else {
            return;
        };
        // a search's deadline must not follow the connection into its next use
        if conn.progress_handler(0, None::<fn() -> bool>).is_err() || !conn.is_autocommit() {
            return;
        }
        // An idle connection keeps no page cache: those pages duplicate the kernel's page cache
        // (the next reader gets them back from it in microseconds), and with up to KEEP idle
        // connections per index × every volume they added up to most of the server's memory.
        let _ = conn.release_memory();
        let mut idle = IDLE.lock().unwrap_or_else(|p| p.into_inner());
        let list = idle.entry(std::mem::take(&mut self.path)).or_default();
        if list.len() < KEEP {
            list.push((self.id, conn));
        }
    }
}

/// [`crate::open_ro`], reusing a pooled connection when one to the same file is idle.
pub fn checkout(path: &Path) -> Option<ReadConn> {
    let id = FileId::of(path)?;
    let pooled = {
        let mut idle = IDLE.lock().unwrap_or_else(|p| p.into_inner());
        let list = idle.get_mut(path);
        match list {
            Some(list) => {
                // connections to a file that is no longer there are dropped, not reused
                list.retain(|(i, _)| *i == id);
                list.pop().map(|(_, c)| c)
            }
            None => None,
        }
    };
    let conn = match pooled {
        Some(c) => c,
        None => crate::open_ro(path)?,
    };
    Some(ReadConn {
        conn: Some(conn),
        path: path.to_owned(),
        id,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An index (real schema, so `open_ro` accepts it) plus a marker table telling files apart.
    fn make(path: &Path, marker: i64) {
        let c = crate::open_rw(path).unwrap();
        c.execute_batch(&format!(
            "CREATE TABLE IF NOT EXISTS m(v); DELETE FROM m; INSERT INTO m VALUES({marker});"
        ))
        .unwrap();
    }

    fn marker(c: &Connection) -> i64 {
        c.query_row("SELECT v FROM m", [], |r| r.get(0)).unwrap()
    }

    fn idle_count(p: &Path) -> usize {
        IDLE.lock().unwrap().get(p).map_or(0, Vec::len)
    }

    #[test]
    fn reuses_and_never_serves_a_replaced_file() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("ix.db");
        make(&p, 1);
        let mut first = checkout(&p).unwrap();
        assert_eq!(marker(&first), 1);
        // a deadline set by one user (here: always expired) must be gone for the next
        first.progress_handler(1, Some(|| true)).unwrap();
        drop(first);
        assert_eq!(idle_count(&p), 1, "given back");
        let again = checkout(&p).unwrap();
        assert_eq!(idle_count(&p), 0, "reused, not opened anew");
        assert_eq!(
            marker(&again),
            1,
            "no leftover progress handler aborting queries"
        );
        drop(again);

        // the index is rebuilt: a new file at the same path
        std::fs::remove_file(&p).unwrap();
        for ext in ["-wal", "-shm"] {
            let _ = std::fs::remove_file(d.path().join(format!("ix.db{ext}")));
        }
        make(&p, 2);
        assert_eq!(marker(&checkout(&p).unwrap()), 2);

        std::fs::remove_file(&p).unwrap();
        assert!(checkout(&p).is_none(), "no index, no connection");
    }
}
