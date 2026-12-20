//! Login sessions: what the `cppwd`/`cppws` cookie carries (docs/REFACTOR-login-sessions.md).
//!
//! upstream puts the **password itself** in the cookie unless its session DB is on. Here the
//! cookie is always a random 256-bit token; the server keeps only its SHA-256 ([`TokenDigest`]),
//! so neither a leaked cookie jar, a memory dump nor the database file yields a password or a
//! usable cookie, and logging out kills the token.
//!
//! Sessions live in memory (every request looks one up) **and** in SQLite,
//! `<hist>/fileparty-sessions.db`, so a restart (deploy, reboot, container restart) logs nobody out.
//! Without a global `hist` they are memory-only and end with the process, as before.
//!
//! A session ends when it is idle longer than `logout` (sliding), when it is older than
//! `logout-max` (absolute), when it is revoked (logout, "log out everywhere", a password change)
//! or when the account's credential no longer matches the [`CredStamp`] it was opened with.
//! Every user holds at most [`MAX_PER_USER`]; the least recently used go first.

use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use base64::Engine;
use dashmap::DashMap;
use fp_config::UserName;
use rusqlite::{Connection, params};
use sha2::{Digest, Sha256};

use crate::db::unix_now;

pub const SESSIONS_DB_NAME: &str = "fileparty-sessions.db";
/// Prefix that makes our tokens recognisable (and never a plausible password).
const PREFIX: &str = "fps_";
/// Most sessions one user may hold: a script signing in with `?pw=` navigations, or a phone that
/// loses its cookies, cannot fill memory or the database. Plenty for every browser a person owns.
pub const MAX_PER_USER: usize = 32;
/// `last_used` is written to the database at most this often per session (no write per request);
/// after a crash a session may look up to this much older than it is.
const TOUCH_EVERY_S: i64 = 60;
/// Browsers cap a cookie's lifetime at 400 days (RFC 6265bis §5.6.1); a longer `Max-Age` is cut.
const COOKIE_CAP_S: i64 = 400 * 86_400;

/// A session token as handed to the client. Not `Debug`/`Display`/`Clone`: it must not reach
/// logs, and only the cookie carries it. The server never keeps it, only its [`TokenDigest`].
pub struct SessionToken(String);

impl SessionToken {
    pub fn expose(&self) -> &str {
        &self.0
    }
}

/// SHA-256 of a session token: the only form the server stores or looks up. A distinct type, so
/// a token cannot be stored, nor a digest sent as a cookie, by mistake. A fast hash is right
/// here: the token has 256 random bits, there is no dictionary to slow down.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct TokenDigest([u8; 32]);

impl TokenDigest {
    fn of(token: &str) -> TokenDigest {
        TokenDigest(Sha256::digest(token.as_bytes()).into())
    }
}

/// Which credential of the account a session was opened with: a keyed hash of the account's
/// configured secret (or its `chpw` override), computed by the authenticator
/// (`Authenticator::cred_stamp`). A session is valid only while the account's current stamp
/// equals the stored one, so removing the account or changing its password (`chpw`, or in the
/// config, then reloading) ends its sessions at once — as with upstream, whose cookie *is* the
/// password. Keyed with [`Sessions::stamp_key`], which is kept in the session database, so a
/// stamp means the same after a restart.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct CredStamp(pub(crate) [u8; 32]);

/// How long sessions live: `logout` (idle, sliding) and `logout-max` (absolute). Part of the
/// config snapshot, passed in on every call, so a reload applies to existing sessions too.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Lifetime {
    pub idle: Duration,
    pub max: Duration,
}

impl Lifetime {
    pub fn from_config(g: &fp_config::global::Global) -> Lifetime {
        Lifetime {
            idle: g.session_idle,
            max: g.session_max,
        }
    }

    fn idle_s(&self) -> i64 {
        self.idle.as_secs().min(i64::MAX as u64) as i64
    }

    fn max_s(&self) -> i64 {
        self.max.as_secs().min(i64::MAX as u64) as i64
    }

    fn expired(&self, e: &Entry, now: i64) -> bool {
        now - e.last_used > self.idle_s() || now - e.created > self.max_s()
    }

    /// The cookie's `Max-Age` for a session used `now`: until it would idle out, or reach its
    /// absolute end, whichever is first (and never past the browsers' cap).
    fn cookie_max_age(&self, e: &Entry, now: i64) -> Duration {
        let left = self
            .idle_s()
            .min(self.max_s() - (now - e.created))
            .clamp(0, COOKIE_CAP_S);
        Duration::from_secs(left as u64)
    }

    /// How often the cookie is re-sent to slide its expiry along with the session's: a quarter
    /// of the idle time, between a minute and a day. Re-sending on every request would put a
    /// `Set-Cookie` on every thumbnail.
    fn refresh_every(&self) -> i64 {
        (self.idle_s() / 4).clamp(60, 86_400)
    }
}

/// A new session: the token for the cookie, and how long the cookie should live.
pub struct Issued {
    pub token: SessionToken,
    pub max_age: Duration,
}

/// A live session as looked up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Live {
    pub user: UserName,
    pub(crate) stamp: CredStamp,
    /// The session slid far enough that the browser should get the cookie again with this
    /// `Max-Age` (see [`Lifetime::refresh_every`]).
    pub refresh: Option<Duration>,
}

impl std::fmt::Debug for CredStamp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CredStamp(..)")
    }
}

#[derive(Clone)]
struct Entry {
    user: UserName,
    stamp: CredStamp,
    /// Unix seconds.
    created: i64,
    last_used: i64,
    /// `last_used` as the database has it (written every [`TOUCH_EVERY_S`]).
    stored_last_used: i64,
    /// When the browser last got the cookie (memory only: after a restart it is re-sent once).
    cookie_at: i64,
}

pub struct Sessions {
    mem: DashMap<TokenDigest, Entry>,
    /// `None`: memory-only (no `hist`).
    db: Option<Mutex<Connection>>,
    /// Keys the credential stamps; stored in the database so stamps survive restarts.
    key: [u8; 32],
}

const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS meta (
        k TEXT PRIMARY KEY,
        v BLOB NOT NULL
    );
    CREATE TABLE IF NOT EXISTS sessions (
        digest    BLOB PRIMARY KEY,   -- SHA-256 of the token; the token itself is never stored
        user      TEXT NOT NULL,
        stamp     BLOB NOT NULL,      -- CredStamp: which credential it was opened with
        created   INTEGER NOT NULL,   -- unix seconds
        last_used INTEGER NOT NULL
    );
    CREATE INDEX IF NOT EXISTS sessions_user ON sessions(user);";

impl Sessions {
    /// Memory-only sessions: they end with the process.
    pub fn in_memory() -> Sessions {
        Sessions {
            mem: DashMap::new(),
            db: None,
            key: rand::random(),
        }
    }

    /// Sessions kept in the database at `path` (made if missing), loading the ones it has.
    pub fn open(path: &Path) -> Result<Sessions, rusqlite::Error> {
        let c = crate::db::open_private(path, SCHEMA)?;
        let key = stamp_key(&c)?;
        let mem = DashMap::new();
        {
            let mut st =
                c.prepare("SELECT digest, user, stamp, created, last_used FROM sessions")?;
            let rows = st.query_map([], |r| {
                Ok((
                    r.get::<_, Vec<u8>>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Vec<u8>>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, i64>(4)?,
                ))
            })?;
            for row in rows {
                let (digest, user, stamp, created, last_used) = row?;
                // a row this version cannot read is skipped (and swept with the expired ones)
                let (Ok(digest), Ok(stamp), Ok(user)) = (
                    <[u8; 32]>::try_from(digest.as_slice()),
                    <[u8; 32]>::try_from(stamp.as_slice()),
                    UserName::new(&user),
                ) else {
                    continue;
                };
                mem.insert(
                    TokenDigest(digest),
                    Entry {
                        user,
                        stamp: CredStamp(stamp),
                        created,
                        last_used,
                        stored_last_used: last_used,
                        cookie_at: last_used,
                    },
                );
            }
        }
        Ok(Sessions {
            mem,
            db: Some(Mutex::new(c)),
            key,
        })
    }

    /// Whether sessions survive a restart.
    pub fn persistent(&self) -> bool {
        self.db.is_some()
    }

    pub(crate) fn stamp_key(&self) -> &[u8; 32] {
        &self.key
    }

    /// Sessions held right now (all users).
    pub fn len(&self) -> usize {
        self.mem.len()
    }

    pub fn is_empty(&self) -> bool {
        self.mem.is_empty()
    }

    pub fn looks_like_token(s: &str) -> bool {
        s.starts_with(PREFIX)
    }

    /// Start a session for `user` (whose password was just verified).
    pub fn create(&self, user: UserName, stamp: CredStamp, life: Lifetime) -> Issued {
        self.create_at(user, stamp, life, unix_now())
    }

    fn create_at(&self, user: UserName, stamp: CredStamp, life: Lifetime, now: i64) -> Issued {
        self.make_room(&user);
        let raw: [u8; 32] = rand::random();
        let token = format!(
            "{PREFIX}{}",
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(raw)
        );
        let d = TokenDigest::of(&token);
        let e = Entry {
            user,
            stamp,
            created: now,
            last_used: now,
            stored_last_used: now,
            cookie_at: now,
        };
        let max_age = life.cookie_max_age(&e, now);
        self.write("save a session", |c| {
            c.execute(
                "INSERT OR REPLACE INTO sessions (digest, user, stamp, created, last_used)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![&d.0[..], e.user.as_str(), &e.stamp.0[..], now, now],
            )
        });
        self.mem.insert(d, e);
        Issued {
            token: SessionToken(token),
            max_age,
        }
    }

    /// Below [`MAX_PER_USER`] before adding one: the least recently used sessions go.
    fn make_room(&self, user: &UserName) {
        let mut held: Vec<(i64, TokenDigest)> = self
            .mem
            .iter()
            .filter(|e| &e.user == user)
            .map(|e| (e.last_used, *e.key()))
            .collect();
        if held.len() < MAX_PER_USER {
            return;
        }
        held.sort_unstable_by_key(|(t, _)| *t);
        let excess = held.len() + 1 - MAX_PER_USER;
        tracing::info!(
            user = user.as_str(),
            "{excess} oldest session(s) ended: at most {MAX_PER_USER} per user"
        );
        for (_, d) in held.into_iter().take(excess) {
            self.remove(d);
        }
    }

    /// The session behind `tok`, if live; marks it used (sliding the idle timeout). Expired
    /// sessions are removed. Callers check the stamp (`Authenticator::session_user`).
    pub fn lookup(&self, tok: &str, life: Lifetime) -> Option<Live> {
        self.lookup_at(tok, life, unix_now())
    }

    fn lookup_at(&self, tok: &str, life: Lifetime, now: i64) -> Option<Live> {
        if !Self::looks_like_token(tok) {
            return None;
        }
        let d = TokenDigest::of(tok);
        let mut e = self.mem.get_mut(&d)?;
        if life.expired(&e, now) {
            drop(e);
            self.remove(d);
            return None;
        }
        // a clock that stepped back must not make a session look newer than it was
        e.last_used = e.last_used.max(now);
        let touch = now - e.stored_last_used >= TOUCH_EVERY_S;
        if touch {
            e.stored_last_used = now;
        }
        let refresh = (now - e.cookie_at >= life.refresh_every()).then(|| {
            e.cookie_at = now;
            life.cookie_max_age(&e, now)
        });
        let live = Live {
            user: e.user.clone(),
            stamp: e.stamp,
            refresh,
        };
        drop(e); // never hold a map shard while waiting for the database
        if touch {
            self.write("mark a session used", |c| {
                c.execute(
                    "UPDATE sessions SET last_used = ?1 WHERE digest = ?2",
                    params![now, &d.0[..]],
                )
            });
        }
        Some(live)
    }

    /// End one session (logout on this device); unknown tokens are ignored.
    pub fn revoke(&self, tok: &str) {
        self.remove(TokenDigest::of(tok));
    }

    /// End every session of `user` (log out everywhere, a password change). How many ended.
    pub fn revoke_user(&self, user: &UserName) -> usize {
        let before = self.mem.len();
        self.mem.retain(|_, e| &e.user != user);
        self.write("end a user's sessions", |c| {
            c.execute("DELETE FROM sessions WHERE user = ?1", [user.as_str()])
        });
        before.saturating_sub(self.mem.len())
    }

    /// Drop expired sessions (housekeeping, every 10 minutes). How many ended.
    pub fn sweep(&self, life: Lifetime) -> usize {
        self.sweep_at(life, unix_now())
    }

    fn sweep_at(&self, life: Lifetime, now: i64) -> usize {
        let before = self.mem.len();
        self.mem.retain(|_, e| !life.expired(e, now));
        self.write("delete expired sessions", |c| {
            c.execute(
                "DELETE FROM sessions WHERE last_used < ?1 OR created < ?2",
                params![now - life.idle_s(), now - life.max_s()],
            )
        });
        before.saturating_sub(self.mem.len())
    }

    fn remove(&self, d: TokenDigest) {
        self.mem.remove(&d);
        self.write("delete a session", |c| {
            c.execute("DELETE FROM sessions WHERE digest = ?1", [&d.0[..]])
        });
    }

    /// One database write. A failure is logged and otherwise ignored: memory stays the truth
    /// for this process, so the only loss is that the change does not survive a restart.
    fn write(&self, what: &str, f: impl FnOnce(&Connection) -> rusqlite::Result<usize>) {
        let Some(db) = &self.db else { return };
        let c = db.lock().unwrap_or_else(|p| p.into_inner());
        if let Err(e) = f(&c) {
            tracing::error!("sessions: cannot {what} in the database: {e}");
        }
    }
}

/// The stamp key kept in the database, made on first use.
fn stamp_key(c: &Connection) -> Result<[u8; 32], rusqlite::Error> {
    use rusqlite::OptionalExtension;
    let have: Option<Vec<u8>> = c
        .query_row("SELECT v FROM meta WHERE k = 'stamp-key'", [], |r| r.get(0))
        .optional()?;
    if let Some(k) = have.and_then(|v| <[u8; 32]>::try_from(v.as_slice()).ok()) {
        return Ok(k);
    }
    let k: [u8; 32] = rand::random();
    c.execute(
        "INSERT OR REPLACE INTO meta (k, v) VALUES ('stamp-key', ?1)",
        [&k[..]],
    )?;
    Ok(k)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIFE: Lifetime = Lifetime {
        idle: Duration::from_secs(3600),
        max: Duration::from_secs(10 * 3600),
    };

    fn alice() -> UserName {
        UserName::new("alice").unwrap()
    }

    #[test]
    fn create_lookup_revoke() {
        let s = Sessions::in_memory();
        let st = CredStamp([7; 32]);
        let t = s.create(alice(), st, LIFE);
        assert!(t.token.expose().starts_with(PREFIX) && t.token.expose().len() > 40);
        assert_eq!(
            t.max_age, LIFE.idle,
            "the cookie lives as long as an idle session"
        );
        let live = s.lookup(t.token.expose(), LIFE).unwrap();
        assert_eq!((live.user, live.stamp), (alice(), st));
        assert!(s.lookup("fps_forged", LIFE).is_none());
        assert!(s.lookup("hunter2", LIFE).is_none());
        s.revoke(t.token.expose());
        assert!(s.lookup(t.token.expose(), LIFE).is_none());
    }

    #[test]
    fn idle_and_absolute_expiry() {
        let s = Sessions::in_memory();
        let t0 = 1_000_000;
        let a = s.create_at(alice(), CredStamp([1; 32]), LIFE, t0);
        let tok = a.token.expose();
        // used every 50 minutes: the idle timeout slides along…
        let mut now = t0;
        for _ in 0..11 {
            now += 3000;
            if now - t0 > 10 * 3600 {
                break;
            }
            assert!(
                s.lookup_at(tok, LIFE, now).is_some(),
                "alive at +{}s",
                now - t0
            );
        }
        // …but the absolute maximum ends it however busy it is
        assert!(s.lookup_at(tok, LIFE, t0 + 10 * 3600 + 1).is_none());
        assert!(s.is_empty(), "an expired session is removed when seen");

        let b = s.create_at(alice(), CredStamp([1; 32]), LIFE, t0);
        assert!(
            s.lookup_at(b.token.expose(), LIFE, t0 + 3601).is_none(),
            "idle longer than `logout`"
        );
        // the sweep finds the ones nobody looks up
        let _c = s.create_at(alice(), CredStamp([1; 32]), LIFE, t0);
        let _d = s.create_at(alice(), CredStamp([1; 32]), LIFE, t0 + 3000);
        assert_eq!(s.sweep_at(LIFE, t0 + 3700), 1);
        assert_eq!(s.len(), 1);
    }

    #[test]
    fn the_cookie_is_refreshed_as_the_session_slides() {
        let s = Sessions::in_memory();
        let t0 = 1_000_000;
        let a = s.create_at(alice(), CredStamp([1; 32]), LIFE, t0);
        let tok = a.token.expose();
        // refresh_every = idle / 4 = 900 s
        assert_eq!(s.lookup_at(tok, LIFE, t0 + 10).unwrap().refresh, None);
        let r = s.lookup_at(tok, LIFE, t0 + 900).unwrap().refresh;
        assert_eq!(
            r,
            Some(LIFE.idle),
            "slid: the browser gets the cookie again"
        );
        assert_eq!(
            s.lookup_at(tok, LIFE, t0 + 901).unwrap().refresh,
            None,
            "once"
        );
        // kept busy until near the absolute end, the cookie then gets only what is left
        for t in (901..9 * 3600).step_by(3000) {
            assert!(s.lookup_at(tok, LIFE, t0 + t as i64).is_some());
        }
        let r = s
            .lookup_at(tok, LIFE, t0 + 9 * 3600 + 1800)
            .unwrap()
            .refresh;
        assert_eq!(r, Some(Duration::from_secs(1800)));
    }

    #[test]
    fn at_most_max_per_user_oldest_go_first() {
        let s = Sessions::in_memory();
        let st = CredStamp([1; 32]);
        let toks: Vec<Issued> = (0..MAX_PER_USER as i64)
            .map(|i| s.create_at(alice(), st, LIFE, 1_000_000 + i))
            .collect();
        let bob = s.create_at(UserName::new("bob").unwrap(), st, LIFE, 1_000_000);
        let newest = s.create_at(alice(), st, LIFE, 1_000_100);
        assert_eq!(s.len(), MAX_PER_USER + 1);
        let now = 1_000_200;
        assert!(
            s.lookup_at(toks[0].token.expose(), LIFE, now).is_none(),
            "the oldest went"
        );
        assert!(s.lookup_at(toks[1].token.expose(), LIFE, now).is_some());
        assert!(s.lookup_at(newest.token.expose(), LIFE, now).is_some());
        assert!(
            s.lookup_at(bob.token.expose(), LIFE, now).is_some(),
            "other users untouched"
        );
    }

    /// The restart case: a second `Sessions` on the same file (as a new process would open it)
    /// knows every session, the stamp key, the last use; revocations and sweeps persist too.
    #[test]
    fn sessions_survive_a_restart() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("hist/new").join(SESSIONS_DB_NAME);
        let st = CredStamp([9; 32]);
        let (keep, gone, all1, all2, key);
        {
            let s = Sessions::open(&path).unwrap();
            assert!(s.persistent());
            key = *s.stamp_key();
            keep = s.create(alice(), st, LIFE);
            gone = s.create(alice(), st, LIFE);
            let bob = UserName::new("bob").unwrap();
            all1 = s.create(bob.clone(), st, LIFE);
            all2 = s.create(bob.clone(), st, LIFE);
            s.revoke(gone.token.expose());
            assert_eq!(s.revoke_user(&bob), 2);
        }
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "credential hashes: owner only");
            let raw = std::fs::read(&path).unwrap();
            let tok = keep.token.expose().as_bytes();
            assert!(
                !raw.windows(tok.len()).any(|w| w == tok),
                "the token itself is never written"
            );
        }
        let s = Sessions::open(&path).unwrap();
        assert_eq!(s.stamp_key(), &key, "the stamp key is stable");
        let live = s
            .lookup(keep.token.expose(), LIFE)
            .expect("still signed in");
        assert_eq!((live.user, live.stamp), (alice(), st));
        for t in [&gone, &all1, &all2] {
            assert!(
                s.lookup(t.token.expose(), LIFE).is_none(),
                "revoked stays revoked"
            );
        }
        // expiry is decided on the stored times: an idle limit shorter than its age ends it
        let short = Lifetime {
            idle: Duration::ZERO,
            max: LIFE.max,
        };
        assert_eq!(s.sweep_at(short, unix_now() + 5), 1);
        drop(s);
        assert!(
            Sessions::open(&path).unwrap().is_empty(),
            "the sweep persisted"
        );
    }
}
