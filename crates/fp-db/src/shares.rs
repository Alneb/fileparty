//! The share database (`fileparty-shares.db`, never upstream's `shares.db`, so both servers can run
//! side by side) and the one-shot importer from upstream's.
//!
//! Differences from upstream's `sh`/`sf` tables:
//! - passwords are argon2id PHC hashes (upstream: plaintext under the default `ah-alg none`);
//! - the owner's IdP groups at creation are kept, for the per-request owner check;
//! - `expires` is NULL for "never" (upstream: 0, which its extend action mistook for "expired");
//! - a file share's names live in `share_files`, cascading on delete.

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Mutex;

use fp_vfs::{GroupName, Perms, Share, ShareKey, UserName, VPath};
use rusqlite::{Connection, OptionalExtension, params};

pub const SHARES_DB_NAME: &str = "fileparty-shares.db";

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS shares (
    key TEXT PRIMARY KEY,
    src TEXT NOT NULL,
    perms TEXT NOT NULL,
    pw TEXT,
    owner TEXT NOT NULL,
    owner_groups TEXT NOT NULL DEFAULT '',
    created INTEGER NOT NULL,
    expires INTEGER
);
CREATE TABLE IF NOT EXISTS share_files (
    key TEXT NOT NULL REFERENCES shares(key) ON DELETE CASCADE,
    name TEXT NOT NULL,
    PRIMARY KEY (key, name)
);
PRAGMA user_version = 1;
";

pub struct ShareDb {
    c: Mutex<Connection>,
}

#[derive(Debug, thiserror::Error)]
pub enum ShareDbError {
    #[error(transparent)]
    Sql(#[from] rusqlite::Error),
    #[error("{0}")]
    Other(String),
}

impl ShareDb {
    pub fn open(path: &Path) -> Result<ShareDb, ShareDbError> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| ShareDbError::Other(e.to_string()))?;
        }
        let c = crate::open_plain(path)?;
        let v: i64 = c.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if v > 1 {
            return Err(ShareDbError::Other(format!(
                "{} is from a newer fileparty (schema {v})",
                path.display()
            )));
        }
        c.execute_batch(SCHEMA)?;
        Ok(ShareDb { c: Mutex::new(c) })
    }

    /// Every share; rows that no longer parse are logged and left out (never deleted).
    pub fn load(&self) -> Result<Vec<Share>, ShareDbError> {
        let c = self.c.lock().unwrap();
        let mut files = std::collections::HashMap::<String, BTreeSet<String>>::new();
        let mut st = c.prepare("SELECT key, name FROM share_files")?;
        for r in st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
            let (k, n) = r?;
            files.entry(k).or_default().insert(n);
        }
        let mut st = c.prepare(
            "SELECT key, src, perms, pw, owner, owner_groups, created, expires FROM shares",
        )?;
        type Row = (
            String,
            String,
            String,
            Option<String>,
            String,
            String,
            i64,
            Option<i64>,
        );
        let rows = st.query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
                r.get(7)?,
            ))
        })?;
        let mut out = Vec::new();
        for r in rows {
            let (key, src, perms, pw, owner, groups, created, expires): Row = r?;
            let share = (|| {
                Some(Share {
                    key: ShareKey::new(&key)?,
                    src: VPath::parse(&src).ok()?,
                    files: files.remove(&key),
                    perms: Perms::parse(&perms).ok()? & fp_vfs::GRANTABLE,
                    pw,
                    owner: UserName::new(&owner).ok()?,
                    owner_groups: groups
                        .split(',')
                        .filter(|g| !g.is_empty())
                        .filter_map(|g| GroupName::new(g).ok())
                        .collect(),
                    created,
                    expires,
                })
            })();
            match share {
                Some(s) => out.push(s),
                None => tracing::warn!(key, "shares: unreadable row skipped"),
            }
        }
        Ok(out)
    }

    /// Insert a new share; `false` if the key exists.
    pub fn insert(&self, s: &Share) -> Result<bool, ShareDbError> {
        let mut c = self.c.lock().unwrap();
        let tx = c.transaction()?;
        let groups: Vec<&str> = s.owner_groups.iter().map(|g| g.as_str()).collect();
        let n = tx.execute(
            "INSERT OR IGNORE INTO shares (key, src, perms, pw, owner, owner_groups, created, expires)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                s.key.as_str(),
                s.src.as_str(),
                s.perms.letters(),
                s.pw,
                s.owner.as_str(),
                groups.join(","),
                s.created,
                s.expires
            ],
        )?;
        if n == 0 {
            return Ok(false);
        }
        for f in s.files.iter().flatten() {
            tx.execute(
                "INSERT INTO share_files (key, name) VALUES (?1, ?2)",
                params![s.key.as_str(), f],
            )?;
        }
        tx.commit()?;
        Ok(true)
    }

    pub fn delete(&self, key: &ShareKey) -> Result<bool, ShareDbError> {
        let c = self.c.lock().unwrap();
        Ok(c.execute("DELETE FROM shares WHERE key = ?1", [key.as_str()])? > 0)
    }

    /// Returns `false` if no such share exists (e.g. it was deleted concurrently), so the caller
    /// does not resurrect a gone share in its in-memory map.
    pub fn set_expires(&self, key: &ShareKey, expires: Option<i64>) -> Result<bool, ShareDbError> {
        let c = self.c.lock().unwrap();
        Ok(c.execute(
            "UPDATE shares SET expires = ?2 WHERE key = ?1",
            params![key.as_str(), expires],
        )? > 0)
    }

    /// Delete shares that expired before `before` (upstream: `shr-rt` minutes after expiry, so a
    /// lapsed share can still be revived for a while). Returns their keys.
    pub fn prune(&self, before: i64) -> Result<Vec<ShareKey>, ShareDbError> {
        let c = self.c.lock().unwrap();
        let mut st = c.prepare(
            "DELETE FROM shares WHERE expires IS NOT NULL AND expires < ?1 RETURNING key",
        )?;
        let keys = st
            .query_map([before], |r| r.get::<_, String>(0))?
            .filter_map(|k| k.ok().and_then(|k| ShareKey::new(&k)))
            .collect();
        Ok(keys)
    }

    pub fn exists(&self, key: &ShareKey) -> Result<bool, ShareDbError> {
        let c = self.c.lock().unwrap();
        Ok(c.query_row(
            "SELECT 1 FROM shares WHERE key = ?1",
            [key.as_str()],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
    }
}

/// What [`import_upstream`] did.
#[derive(Debug, Default)]
pub struct ImportReport {
    pub imported: Vec<String>,
    /// Already in our database (a re-run): left as they are.
    pub existing: Vec<String>,
    /// (key, why)
    pub skipped: Vec<(String, String)>,
}

/// How upstream stored share passwords, which its `ah-alg` decides (the same config ours reads).
pub enum UpstreamPw<'a> {
    /// `ah-alg none` (its default): plaintext, hashed here with the given function.
    Plain(&'a dyn Fn(&str) -> Result<String, String>),
    /// `ah-alg argon2`: upstream's `+…` hashes, kept verbatim (verified with the config's
    /// `ah-salt`, like account passwords).
    Hashed,
}

/// Copy upstream's shares (`shares.db`, schema 1–2) into ours. Read-only on the source;
/// idempotent (keys we have are left alone).
pub fn import_upstream(
    src: &Path,
    dst: &ShareDb,
    pw_mode: UpstreamPw<'_>,
) -> Result<ImportReport, ShareDbError> {
    let c = Connection::open_with_flags(src, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let sver: Option<i64> = c
        .query_row("SELECT v FROM kv WHERE k = 'sver'", [], |r| r.get(0))
        .optional()?;
    if !matches!(sver, Some(1 | 2)) {
        return Err(ShareDbError::Other(format!(
            "{}: not an upstream shares.db of a known version (sver {sver:?})",
            src.display()
        )));
    }
    let mut files = std::collections::HashMap::<String, BTreeSet<String>>::new();
    let mut st = c.prepare("SELECT k, vp FROM sf")?;
    for r in st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
        let (k, n) = r?;
        files.entry(k).or_default().insert(n);
    }
    // positional, as upstream reads it: k, pw, vp, pr, st, un, t0, t1
    let mut st = c.prepare("SELECT k, pw, vp, pr, st, un, t0, t1 FROM sh")?;
    type Row = (String, String, String, String, i64, String, f64, f64);
    let rows: Vec<Row> = st
        .query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                r.get(2)?,
                r.get(3)?,
                r.get::<_, Option<i64>>(4)?.unwrap_or(0),
                r.get(5)?,
                r.get::<_, Option<f64>>(6)?.unwrap_or(0.0),
                r.get::<_, Option<f64>>(7)?.unwrap_or(0.0),
            ))
        })?
        .collect::<rusqlite::Result<_>>()?;

    let mut rep = ImportReport::default();
    for (k, pw, vp, pr, nf, un, t0, t1) in rows {
        let skip = |why: &str| (k.clone(), why.to_owned());
        let Some(key) = ShareKey::new(&k) else {
            rep.skipped.push(skip("key is not [0-9A-Za-z_-]{1,64}"));
            continue;
        };
        let Ok(src) = VPath::parse(&vp) else {
            rep.skipped.push(skip("source path is not valid"));
            continue;
        };
        let Ok(owner) = UserName::new(&un) else {
            rep.skipped.push(skip("owner is not a valid user name"));
            continue;
        };
        let Ok(perms) = Perms::parse(&pr) else {
            rep.skipped.push(skip("unknown permission letter"));
            continue;
        };
        let perms = perms & fp_vfs::GRANTABLE;
        if perms.is_empty() {
            rep.skipped.push(skip("grants nothing"));
            continue;
        }
        let pw = match (&pw_mode, pw.is_empty()) {
            (_, true) => None,
            (UpstreamPw::Plain(hash), false) => Some(hash(&pw).map_err(ShareDbError::Other)?),
            (UpstreamPw::Hashed, false) if pw.starts_with('+') => Some(pw),
            (UpstreamPw::Hashed, false) => {
                rep.skipped.push(skip("password is not an `ah-alg` hash"));
                continue;
            }
        };
        let files = files.remove(&k);
        if nf > 0 && files.as_ref().is_none_or(|f| f.is_empty()) {
            rep.skipped.push(skip("file share without its files"));
            continue;
        }
        let share = Share {
            key,
            src,
            files: if nf > 0 { files } else { None },
            perms,
            pw,
            owner,
            owner_groups: BTreeSet::new(),
            created: t0 as i64,
            expires: (t1 > 0.0).then_some(t1 as i64),
        };
        if dst.insert(&share)? {
            rep.imported.push(k);
        } else {
            rep.existing.push(k);
        }
    }
    Ok(rep)
}
