//! API tokens (phase 9; docs/TOKENS.md): long-lived credentials a signed-in user makes for a
//! script or app (ship.sh, atlas, bd-archive, a WebDAV client). A token acts as its owner,
//! narrowed by its own [`Scope`] (permissions, folders), and expires or is revoked.
//!
//! - The text is `fpt_<id>_<secret>`: `id` (12 hex) names the row, `secret` (256 random bits,
//!   base64url) proves it. Only SHA-256 of the secret is kept, so the database alone cannot be
//!   used to sign in; a fast hash is right for a full-entropy secret (no dictionary to slow).
//!   The text is shown once, at creation.
//! - Kept in SQLite, `<hist>/fileparty-tokens.db` (global `hist`), so they survive restarts.
//! - `last_used` is written at most once a minute per token (no write per request).
//! - The owner's IdP groups at creation are stored with the token: a token request comes from
//!   outside Authelia, with no IdP headers to read them from.

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Mutex;

use base64::Engine;
use rusqlite::{Connection, OptionalExtension, params};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use fp_config::{GroupName, Perms, UserName, VPath};
use fp_vfs::Scope;

use crate::db::unix_now as now;

pub const TOKENS_DB_NAME: &str = "fileparty-tokens.db";
/// Every token starts with this (nginx and humans can tell a token from a password).
pub const PREFIX: &str = "fpt_";
const TOUCH_EVERY_S: i64 = 60;
/// Most tokens one user may hold (a runaway script cannot fill the database).
pub const MAX_PER_USER: usize = 100;

/// One token as listed (never with its secret).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct TokenInfo {
    pub id: String,
    #[serde(serialize_with = "ser_user")]
    pub owner: UserName,
    pub name: String,
    /// Permission letters (`Perms::letters`), e.g. `"rw"`.
    pub perms: String,
    /// Folders it is limited to (virtual paths, `/`-prefixed); empty = everywhere.
    pub paths: Vec<String>,
    pub created: i64,
    pub expires: Option<i64>,
    pub last_used: Option<i64>,
    /// Declared in the config's `[tokens]`: fixed there, not revocable here.
    pub from_config: bool,
}

/// What a valid token stands for.
#[derive(Debug, Clone)]
pub struct TokenUser {
    pub id: String,
    pub owner: UserName,
    pub groups: BTreeSet<GroupName>,
    pub scope: Scope,
}

/// A request to make a token.
pub struct NewToken<'a> {
    pub owner: &'a UserName,
    pub groups: &'a BTreeSet<GroupName>,
    pub name: &'a str,
    pub perms: Perms,
    pub paths: &'a [VPath],
    /// Seconds from now; `None` = until revoked.
    pub lifetime: Option<u64>,
}

#[derive(Debug, thiserror::Error)]
pub enum TokenError {
    #[error("tokens need a database: set the global `hist`")]
    NoDatabase,
    #[error("a token needs a name (1–64 characters, no control characters)")]
    BadName,
    #[error("a token needs at least one permission")]
    NoPerms,
    #[error("too many tokens (at most {MAX_PER_USER} per user); revoke some first")]
    TooMany,
    #[error("token database: {0}")]
    Db(#[from] rusqlite::Error),
}

pub struct TokenStore {
    db: Option<Mutex<Connection>>,
}

fn digest(secret: &str) -> Vec<u8> {
    Sha256::digest(secret.as_bytes()).to_vec()
}

impl TokenStore {
    /// `path` `None`: no database (tokens cannot be made; none validate).
    pub fn open(path: Option<&Path>) -> Result<TokenStore, rusqlite::Error> {
        let Some(path) = path else {
            return Ok(TokenStore { db: None });
        };
        let c = crate::db::open_private(
            path,
            "CREATE TABLE IF NOT EXISTS tokens (
                id        TEXT PRIMARY KEY,
                hash      BLOB NOT NULL,
                owner     TEXT NOT NULL,
                groups    TEXT NOT NULL,      -- JSON array, the owner's groups at creation
                name      TEXT NOT NULL,
                perms     TEXT NOT NULL,      -- letters
                paths     TEXT NOT NULL,      -- JSON array of vpaths
                created   INTEGER NOT NULL,
                expires   INTEGER,
                last_used INTEGER
             );
             CREATE INDEX IF NOT EXISTS tokens_owner ON tokens(owner);",
        )?;
        Ok(TokenStore {
            db: Some(Mutex::new(c)),
        })
    }

    pub fn enabled(&self) -> bool {
        self.db.is_some()
    }

    /// Makes a token; returns it as listed, and its text (shown once).
    pub fn create(&self, t: &NewToken<'_>) -> Result<(TokenInfo, String), TokenError> {
        let db = self.db.as_ref().ok_or(TokenError::NoDatabase)?;
        let name = t.name.trim();
        if name.is_empty() || name.chars().count() > 64 || name.chars().any(char::is_control) {
            return Err(TokenError::BadName);
        }
        if t.perms.is_empty() {
            return Err(TokenError::NoPerms);
        }
        let c = db.lock().unwrap();
        let held: i64 = c.query_row(
            "SELECT count(*) FROM tokens WHERE owner = ?1",
            [t.owner.as_str()],
            |r| r.get(0),
        )?;
        if held as usize >= MAX_PER_USER {
            return Err(TokenError::TooMany);
        }
        let id = hex(&rand::random::<[u8; 6]>());
        let secret =
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(rand::random::<[u8; 32]>());
        let created = now();
        let expires = t.lifetime.map(|s| created.saturating_add(s as i64));
        let paths: Vec<String> = t.paths.iter().map(|p| format!("/{}", p.as_str())).collect();
        let groups: Vec<&str> = t.groups.iter().map(|g| g.as_str()).collect();
        c.execute(
            "INSERT INTO tokens (id, hash, owner, groups, name, perms, paths, created, expires)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                id,
                digest(&secret),
                t.owner.as_str(),
                serde_json::to_string(&groups).unwrap_or_default(),
                name,
                t.perms.letters(),
                serde_json::to_string(&paths).unwrap_or_default(),
                created,
                expires
            ],
        )?;
        let info = TokenInfo {
            id: id.clone(),
            owner: t.owner.clone(),
            name: name.to_owned(),
            perms: t.perms.letters(),
            paths,
            created,
            expires,
            last_used: None,
            from_config: false,
        };
        Ok((info, format!("{PREFIX}{id}_{secret}")))
    }

    /// The token `text` stands for, or `None` (unknown, wrong secret, expired, malformed).
    pub fn verify(&self, text: &str) -> Option<TokenUser> {
        let db = self.db.as_ref()?;
        let (id, secret) = text.strip_prefix(PREFIX)?.split_once('_')?;
        if id.len() != 12 || !id.bytes().all(|b| b.is_ascii_hexdigit()) || secret.len() > 64 {
            return None;
        }
        let c = db.lock().unwrap();
        type Row = (
            Vec<u8>,
            String,
            String,
            String,
            String,
            Option<i64>,
            Option<i64>,
        );
        let row: Row = c
            .query_row(
                "SELECT hash, owner, groups, perms, paths, expires, last_used FROM tokens WHERE id = ?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)),
            )
            .optional()
            .ok()
            .flatten()?;
        let (hash, owner, groups, perms, paths, expires, last_used) = row;
        if !bool::from(hash.ct_eq(&digest(secret))) {
            return None;
        }
        let t = now();
        if expires.is_some_and(|e| e <= t) {
            return None;
        }
        if last_used.is_none_or(|l| t - l >= TOUCH_EVERY_S) {
            let _ = c.execute(
                "UPDATE tokens SET last_used = ?1 WHERE id = ?2",
                params![t, id],
            );
        }
        let groups: Vec<String> = serde_json::from_str(&groups).unwrap_or_default();
        let paths: Vec<String> = serde_json::from_str(&paths).unwrap_or_default();
        Some(TokenUser {
            id: id.to_owned(),
            owner: UserName::new(&owner).ok()?,
            groups: groups
                .iter()
                .filter_map(|g| GroupName::new(g).ok())
                .collect(),
            scope: Scope {
                perms: Perms::parse(&perms).ok()?,
                paths: paths.iter().filter_map(|p| VPath::parse(p).ok()).collect(),
            },
        })
    }

    /// Tokens of `owner`, or everyone's (`None`), newest first.
    pub fn list(&self, owner: Option<&UserName>) -> Result<Vec<TokenInfo>, TokenError> {
        let db = self.db.as_ref().ok_or(TokenError::NoDatabase)?;
        let c = db.lock().unwrap();
        let mut st = c.prepare(
            "SELECT id, owner, name, perms, paths, created, expires, last_used FROM tokens
             WHERE ?1 IS NULL OR owner = ?1 ORDER BY created DESC, id",
        )?;
        let rows = st.query_map([owner.map(|o| o.as_str())], |r| {
            let owner: String = r.get(1)?;
            let paths: String = r.get(4)?;
            Ok((
                r.get::<_, String>(0)?,
                owner,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                paths,
                r.get(5)?,
                r.get(6)?,
                r.get(7)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (id, owner, name, perms, paths, created, expires, last_used) = row?;
            let Ok(owner) = UserName::new(&owner) else {
                continue;
            };
            out.push(TokenInfo {
                id,
                owner,
                name,
                perms,
                paths: serde_json::from_str(&paths).unwrap_or_default(),
                created,
                expires,
                last_used,
                from_config: false,
            });
        }
        Ok(out)
    }

    /// Deletes token `id` if `owner` holds it (`None` = any owner: an admin). Whether it existed.
    pub fn revoke(&self, id: &str, owner: Option<&UserName>) -> Result<bool, TokenError> {
        let db = self.db.as_ref().ok_or(TokenError::NoDatabase)?;
        let n = db.lock().unwrap().execute(
            "DELETE FROM tokens WHERE id = ?1 AND (?2 IS NULL OR owner = ?2)",
            params![id, owner.map(|o| o.as_str())],
        )?;
        Ok(n > 0)
    }

    /// Deletes tokens that expired more than a day ago (housekeeping).
    pub fn purge_expired(&self) -> usize {
        let Some(db) = &self.db else { return 0 };
        db.lock()
            .unwrap()
            .execute(
                "DELETE FROM tokens WHERE expires IS NOT NULL AND expires < ?1",
                [now() - 86_400],
            )
            .unwrap_or(0)
    }
}

fn ser_user<S: serde::Serializer>(u: &UserName, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_str(u.as_str())
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user(n: &str) -> UserName {
        UserName::new(n).unwrap()
    }

    #[test]
    fn create_verify_list_revoke() {
        let d = tempfile::tempdir().unwrap();
        let s = TokenStore::open(Some(&d.path().join(TOKENS_DB_NAME))).unwrap();
        let al = user("al");
        let g: BTreeSet<GroupName> = [GroupName::new("music").unwrap()].into();
        let paths = [VPath::parse("/music").unwrap()];
        let (info, text) = s
            .create(&NewToken {
                owner: &al,
                groups: &g,
                name: " ship ",
                perms: Perms::parse("rw").unwrap(),
                paths: &paths,
                lifetime: None,
            })
            .unwrap();
        assert!(text.starts_with("fpt_") && text.len() > 50, "{text}");
        assert_eq!(
            (info.name.as_str(), info.perms.as_str(), info.paths.clone()),
            ("ship", "rwg", vec!["/music".to_owned()]),
            "read implies get"
        );
        let u = s.verify(&text).expect("valid");
        assert_eq!(
            (u.owner.as_str(), u.groups.len(), u.scope.perms),
            ("al", 1, Perms::parse("rw").unwrap())
        );
        assert!(
            u.scope.allows(&VPath::parse("/music/a").unwrap())
                && !u.scope.allows(&VPath::parse("/musicx").unwrap())
        );
        // a wrong secret, a wrong id, junk: nothing
        let mut bad = text.clone();
        bad.pop();
        bad.push(if text.ends_with('A') { 'B' } else { 'A' });
        assert!(s.verify(&bad).is_none());
        assert!(s.verify("fpt_000000000000_x").is_none());
        assert!(s.verify("hunter2").is_none());
        // listing: own and everyone's; no secret anywhere in it
        let listed = serde_json::to_string(&s.list(Some(&al)).unwrap()).unwrap();
        assert!(listed.contains("ship") && !listed.contains(text.split('_').next_back().unwrap()));
        assert!(s.list(Some(&user("bo"))).unwrap().is_empty());
        // someone else cannot revoke it; its owner can, and it stops working
        assert!(!s.revoke(&info.id, Some(&user("bo"))).unwrap());
        assert!(s.revoke(&info.id, Some(&al)).unwrap());
        assert!(s.verify(&text).is_none());
    }

    #[test]
    fn expiry_rules_and_no_database() {
        let d = tempfile::tempdir().unwrap();
        // a hist folder that does not exist yet (fresh install) is made
        let s =
            TokenStore::open(Some(&d.path().join("hist/not/yet").join(TOKENS_DB_NAME))).unwrap();
        let al = user("al");
        let g = BTreeSet::new();
        let mk = |name: &str, perms: &str, life| {
            s.create(&NewToken {
                owner: &al,
                groups: &g,
                name,
                perms: Perms::parse(perms).unwrap(),
                paths: &[],
                lifetime: life,
            })
        };
        let (_, gone) = mk("old", "r", Some(0)).unwrap();
        assert!(s.verify(&gone).is_none(), "expired at once");
        assert!(matches!(mk("", "r", None), Err(TokenError::BadName)));
        assert!(matches!(mk("a\u{7}b", "r", None), Err(TokenError::BadName)));
        assert!(matches!(mk("x", "", None), Err(TokenError::NoPerms)));
        let none = TokenStore::open(None).unwrap();
        assert!(!none.enabled() && none.verify(&gone).is_none());
        assert!(matches!(none.list(None), Err(TokenError::NoDatabase)));
    }
}
