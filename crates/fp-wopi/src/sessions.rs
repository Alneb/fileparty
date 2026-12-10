//! Editor sessions, kept in SQLite (`<hist>/fileparty-wopi.db`) so an open document can still be saved
//! after fileparty restarts (the user's decision, 2026-11-20; upstream keeps them in memory).
//!
//! - The access token is 18 random bytes (24 url-safe base64 characters, like upstream); only
//!   its SHA-256 is stored, so the database alone opens no document.
//! - A session records *who* opened the file (account, groups, unlocked share) and the path it
//!   was opened through; every WOPI request re-checks that identity's permissions there, so
//!   revoking access, deleting a share or moving the file ends the session's reach at once.
//! - The file id comes from the file's real path (+ a salt): the folder view and every share
//!   link of one file are one editor document (downstream `wopi_patch.py`; upstream hashes the
//!   path it was opened through, so whichever editor closed last overwrote the others).
//! - `wopi-gate`: a browser launch also gets a **gate key**, the cookie that lets the browser
//!   past the reverse proxy in front of the editor for as long as the session lives
//!   (docs/WOPI.md "The editor gate"). Stored hashed like the token; it opens no file.

use std::path::Path;
use std::sync::Mutex;

use base64::Engine;
use rusqlite::{Connection, OptionalExtension, params};
use sha2::{Digest, Sha256, Sha512};

pub const WOPI_DB_NAME: &str = "fileparty-wopi.db";
/// More live sessions than this is a sign of abuse (upstream: 9000, ~6 MiB in memory).
const MAX_SESSIONS: i64 = 20_000;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS meta (k TEXT PRIMARY KEY, v TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS sessions (
    token_sha TEXT PRIMARY KEY,
    file_id TEXT NOT NULL,
    vpath TEXT NOT NULL,
    user TEXT,
    groups TEXT NOT NULL DEFAULT '',
    share TEXT,
    ro INTEGER NOT NULL,
    origin TEXT NOT NULL,
    expires INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS sessions_expires ON sessions (expires);
";

/// Schema 2: the gate key (`wopi-gate`), NULL for sessions without one (and all of schema 1).
const SCHEMA_2: &str = "
ALTER TABLE sessions ADD COLUMN gate_sha TEXT;
CREATE INDEX IF NOT EXISTS sessions_gate ON sessions (gate_sha) WHERE gate_sha IS NOT NULL;
PRAGMA user_version = 2;
";
const VERSION: i64 = 2;

#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    #[error(transparent)]
    Sql(#[from] rusqlite::Error),
    #[error("{0} is from a newer fileparty (schema {1})")]
    Newer(String, i64),
    #[error("too many office sessions; try again later")]
    TooMany,
}

/// One editor session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    pub file_id: String,
    /// The path the file was opened through (a share path for a share), no leading slash.
    pub vpath: String,
    /// The account; `None` = anonymous.
    pub user: Option<String>,
    /// Config + IdP groups at launch.
    pub groups: Vec<String>,
    /// The password-protected share unlocked at launch.
    pub share: Option<String>,
    /// View only: saving is refused.
    pub ro: bool,
    /// The browser-facing origin (`https://files.example`), for `HostEditUrl`.
    pub origin: String,
    /// Unix seconds.
    pub expires: i64,
}

pub struct SessionDb {
    c: Mutex<Connection>,
    salt: String,
}

fn sha256_hex(s: &str) -> String {
    Sha256::digest(s.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

impl SessionDb {
    /// Open (or create) the database; `None` = in memory (sessions end with the process).
    /// `salt`: `wopi-salt` from the config, else the one stored here (made on first use).
    pub fn open(path: Option<&Path>, salt: Option<&str>) -> Result<SessionDb, SessionError> {
        let c = match path {
            Some(p) => {
                if let Some(dir) = p.parent() {
                    let _ = std::fs::create_dir_all(dir);
                }
                let c = Connection::open(p)?;
                c.busy_timeout(std::time::Duration::from_secs(5))?;
                c.pragma_update(None, "journal_mode", "wal")?;
                c.pragma_update(None, "synchronous", "normal")?;
                c
            }
            None => Connection::open_in_memory()?,
        };
        let v: i64 = c.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if v > VERSION {
            let name = path.map_or(":memory:".into(), |p| p.display().to_string());
            return Err(SessionError::Newer(name, v));
        }
        c.execute_batch(SCHEMA)?;
        if v < 2 {
            c.execute_batch(SCHEMA_2)?;
        }
        let salt = match salt {
            Some(s) => s.to_owned(),
            None => {
                let have: Option<String> = c
                    .query_row("SELECT v FROM meta WHERE k = 'salt'", [], |r| r.get(0))
                    .optional()?;
                match have {
                    Some(s) => s,
                    None => {
                        let s = base64::engine::general_purpose::URL_SAFE_NO_PAD
                            .encode(rand::random::<[u8; 24]>());
                        c.execute("INSERT INTO meta (k, v) VALUES ('salt', ?1)", [&s])?;
                        s
                    }
                }
            }
        };
        Ok(SessionDb {
            c: Mutex::new(c),
            salt,
        })
    }

    /// The editor's id for the file at `real_path` (its canonical path on disk).
    pub fn file_id(&self, real_path: &Path) -> String {
        let mut h = Sha512::new();
        h.update(real_path.as_os_str().as_encoded_bytes());
        h.update(self.salt.as_bytes());
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&h.finalize()[..15])
    }

    /// Store a new session and return its access token.
    pub fn create(&self, s: &Session) -> Result<String, SessionError> {
        Ok(self.insert(s, false)?.0)
    }

    /// [`create`](Self::create) for a browser launch behind `wopi-gate`: also a gate key.
    pub fn create_gated(&self, s: &Session) -> Result<(String, String), SessionError> {
        let (token, gate) = self.insert(s, true)?;
        Ok((token, gate.expect("asked for")))
    }

    fn insert(&self, s: &Session, gated: bool) -> Result<(String, Option<String>), SessionError> {
        let b64 = |b: &[u8]| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b);
        let token = b64(&rand::random::<[u8; 18]>());
        // 32 bytes: it sits in a cookie for the session's life, worth the full size
        let gate = gated.then(|| b64(&rand::random::<[u8; 32]>()));
        let c = self.c.lock().unwrap();
        c.execute("DELETE FROM sessions WHERE expires < ?1", [now()])?;
        let n: i64 = c.query_row("SELECT count(*) FROM sessions", [], |r| r.get(0))?;
        if n >= MAX_SESSIONS {
            return Err(SessionError::TooMany);
        }
        c.execute(
            "INSERT INTO sessions (token_sha, file_id, vpath, user, groups, share, ro, origin, expires, gate_sha)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                sha256_hex(&token),
                s.file_id,
                s.vpath,
                s.user,
                s.groups.join(","),
                s.share,
                s.ro,
                s.origin,
                s.expires,
                gate.as_deref().map(sha256_hex)
            ],
        )?;
        Ok((token, gate))
    }

    /// The live session a gate key belongs to: `(origin, expires)`; `None` when unknown or
    /// expired. The gate opens the editor's pages, never a file, so nothing more is checked.
    pub fn gate(&self, key: &str) -> Result<Option<(String, i64)>, SessionError> {
        if key.is_empty() || key.len() > 64 {
            return Ok(None);
        }
        Ok(self
            .c
            .lock()
            .unwrap()
            .query_row(
                "SELECT origin, expires FROM sessions WHERE gate_sha = ?1 AND expires >= ?2",
                params![sha256_hex(key), now()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?)
    }

    /// The live session of this token; `None` when unknown or expired.
    pub fn get(&self, token: &str) -> Result<Option<Session>, SessionError> {
        if token.is_empty() || token.len() > 64 {
            return Ok(None);
        }
        let c = self.c.lock().unwrap();
        let s = c
            .query_row(
                "SELECT file_id, vpath, user, groups, share, ro, origin, expires
                 FROM sessions WHERE token_sha = ?1 AND expires >= ?2",
                params![sha256_hex(token), now()],
                |r| {
                    let groups: String = r.get(3)?;
                    Ok(Session {
                        file_id: r.get(0)?,
                        vpath: r.get(1)?,
                        user: r.get(2)?,
                        groups: groups
                            .split(',')
                            .filter(|g| !g.is_empty())
                            .map(str::to_owned)
                            .collect(),
                        share: r.get(4)?,
                        ro: r.get(5)?,
                        origin: r.get(6)?,
                        expires: r.get(7)?,
                    })
                },
            )
            .optional()?;
        Ok(s)
    }

    /// End a session (its token was refused by the editor, or the file is gone).
    pub fn revoke(&self, token: &str) -> Result<(), SessionError> {
        self.c.lock().unwrap().execute(
            "DELETE FROM sessions WHERE token_sha = ?1",
            [sha256_hex(token)],
        )?;
        Ok(())
    }

    pub fn live_count(&self) -> Result<i64, SessionError> {
        Ok(self.c.lock().unwrap().query_row(
            "SELECT count(*) FROM sessions WHERE expires >= ?1",
            [now()],
            |r| r.get(0),
        )?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sess(vpath: &str, expires: i64) -> Session {
        Session {
            file_id: "fid".into(),
            vpath: vpath.into(),
            user: Some("al".into()),
            groups: vec!["staff".into(), "ops".into()],
            share: None,
            ro: false,
            origin: "https://files.example".into(),
            expires,
        }
    }

    #[test]
    fn sessions_survive_a_reopen_and_expire() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join(WOPI_DB_NAME);
        let (tok, id) = {
            let db = SessionDb::open(Some(&p), None).unwrap();
            let tok = db.create(&sess("docs/a.docx", now() + 600)).unwrap();
            assert_eq!(tok.len(), 24);
            (tok, db.file_id(Path::new("/srv/docs/a.docx")))
        };
        // "restart": same salt (same ids), token still valid, stored only hashed
        let db = SessionDb::open(Some(&p), None).unwrap();
        assert_eq!(db.file_id(Path::new("/srv/docs/a.docx")), id);
        assert_ne!(db.file_id(Path::new("/srv/docs/b.docx")), id);
        let s = db.get(&tok).unwrap().unwrap();
        assert_eq!(s, sess("docs/a.docx", s.expires));
        let raw = std::fs::read(&p).unwrap();
        assert!(!raw.windows(tok.len()).any(|w| w == tok.as_bytes()));

        assert!(db.get("nope").unwrap().is_none());
        assert!(db.get("").unwrap().is_none());
        let old = db.create(&sess("x", now() - 1)).unwrap();
        assert!(db.get(&old).unwrap().is_none(), "expired");
        db.revoke(&tok).unwrap();
        assert!(db.get(&tok).unwrap().is_none());
        // gate keys: only for gated launches, hashed at rest, gone with the session
        let plain = db.create(&sess("docs/a.docx", now() + 600)).unwrap();
        let (tok2, key) = db.create_gated(&sess("docs/a.docx", now() + 600)).unwrap();
        assert_eq!(key.len(), 43);
        let (origin, _) = db.gate(&key).unwrap().unwrap();
        assert_eq!(origin, "https://files.example");
        assert!(
            db.gate(&plain).unwrap().is_none(),
            "an access token is not a gate key"
        );
        assert!(db.gate(&tok2).unwrap().is_none());
        assert!(db.gate("").unwrap().is_none());
        let raw = std::fs::read(&p).unwrap();
        assert!(!raw.windows(key.len()).any(|w| w == key.as_bytes()));
        db.revoke(&tok2).unwrap();
        assert!(db.gate(&key).unwrap().is_none());
        let (_, old_key) = db.create_gated(&sess("x", now() - 1)).unwrap();
        assert!(db.gate(&old_key).unwrap().is_none(), "expired");
        db.revoke(&plain).unwrap();
        assert_eq!(db.live_count().unwrap(), 0);

        // a configured salt wins; ids change with it
        let other = SessionDb::open(None, Some("pepper")).unwrap();
        assert_ne!(other.file_id(Path::new("/srv/docs/a.docx")), id);
    }

    #[test]
    fn a_schema_1_database_is_upgraded() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join(WOPI_DB_NAME);
        {
            let c = Connection::open(&p).unwrap();
            c.execute_batch(SCHEMA).unwrap();
            c.execute_batch("PRAGMA user_version = 1;").unwrap();
        }
        let db = SessionDb::open(Some(&p), None).unwrap();
        let (_, key) = db.create_gated(&sess("a", now() + 60)).unwrap();
        assert!(db.gate(&key).unwrap().is_some());
        drop(db);
        // and opening it again does not re-run the ALTER
        let db = SessionDb::open(Some(&p), None).unwrap();
        assert!(db.gate(&key).unwrap().is_some());
    }
}
