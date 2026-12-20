//! The lock table (RFC 4918 §6–7), in memory.
//!
//! Locks are keyed by *filesystem* location (volume root + path inside it), so a share and its
//! source volume see the same locks. Policy (the user's choice, 2026-11-20): a lock blocks
//! writes by *other* holders unless they submit the token in `If:`; the holder's own writes pass
//! even when their client forgets the header (several do). Locks expire (at most an hour) and
//! do not survive a restart, which RFC 4918 allows.

use std::collections::HashMap;
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::xml::{LockInfo, Scope};

/// The longest lock we grant; also the default.
pub const MAX_TIMEOUT: Duration = Duration::from_secs(3600);

/// A WOPI lock lives this long unless refreshed (the WOPI spec's 30 minutes).
pub const WOPI_LOCK_TTL: Duration = Duration::from_secs(30 * 60);

/// Longest WOPI lock id we keep (the spec allows 1024 characters).
pub const WOPI_LOCK_MAX: usize = 1024;

/// The most WebDAV locks one holder (account, or IP when anonymous) may have at once. Shared
/// locks never conflict, so without a cap one client with `w` could pile up locks without end
/// (each kept for up to an hour, with its owner text) and every request scans the table. Real
/// clients hold a handful: one per open document.
pub const MAX_LOCKS_PER_HOLDER: usize = 256;

/// The most WebDAV locks in all (with [`crate::xml::MAX_OWNER`], at most ~64 MiB of lock state).
pub const MAX_LOCKS: usize = 16 * 1024;

/// Who took a lock: a WebDAV client (token `urn:uuid:…`) or an office editor over WOPI (token
/// `wopi:<the editor's lock id>`). A WOPI lock is shared by every editor session of the document
/// and blocks *everyone* else — including the same account's WebDAV client, which would
/// otherwise pass as "the holder" and overwrite the open document.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockKind {
    Dav,
    Wopi,
}

/// A WOPI lock request that cannot be honoured; `current` is the WOPI lock id now on the file,
/// empty when the file is unlocked or held by a WebDAV lock (the WOPI `X-WOPI-Lock` reply).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("lock mismatch")]
pub struct WopiConflict {
    pub current: String,
}

fn wopi_token(id: &str) -> String {
    format!("wopi:{id}")
}

/// Who holds or asks: an account, or (anonymous) an address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Holder {
    pub user: Option<String>,
    pub ip: IpAddr,
}

impl Holder {
    fn same(&self, o: &Holder) -> bool {
        match (&self.user, &o.user) {
            (Some(a), Some(b)) => a == b,
            (None, None) => self.ip == o.ip,
            _ => false,
        }
    }
}

/// A filesystem location: the volume root and the `/`-separated path below it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct LockKey {
    pub root: PathBuf,
    pub rel: String,
}

impl LockKey {
    /// `self` is `o` or a folder above it.
    fn contains(&self, o: &LockKey) -> bool {
        self.root == o.root
            && (self.rel == o.rel
                || self.rel.is_empty()
                || o.rel
                    .strip_prefix(self.rel.as_str())
                    .is_some_and(|r| r.starts_with('/')))
    }
}

#[derive(Debug, Clone)]
pub struct Lock {
    /// `urn:uuid:…`
    pub token: String,
    pub key: LockKey,
    /// The lock root as the client addressed it (percent-encoded path).
    pub href: String,
    pub depth_infinite: bool,
    pub scope: Scope,
    pub owner: Option<String>,
    pub owner_is_href: bool,
    pub holder: Holder,
    pub kind: LockKind,
    expires: Instant,
}

impl Lock {
    /// Does this lock apply to `k` (directly, or as an infinite-depth lock above it)?
    fn covers(&self, k: &LockKey) -> bool {
        if self.depth_infinite {
            self.key.contains(k)
        } else {
            self.key == *k
        }
    }

    pub fn remaining(&self) -> Duration {
        self.expires.saturating_duration_since(Instant::now())
    }

    /// A fresh WOPI lock: exclusive, on one file, [`WOPI_LOCK_TTL`].
    fn wopi(key: &LockKey, href: &str, id: &str, holder: Holder) -> Lock {
        Lock {
            token: wopi_token(id),
            key: key.clone(),
            href: href.to_owned(),
            depth_infinite: false,
            scope: Scope::Exclusive,
            owner: None,
            owner_is_href: false,
            holder,
            kind: LockKind::Wopi,
            expires: Instant::now() + WOPI_LOCK_TTL,
        }
    }

    /// The editor's lock id, for a WOPI lock.
    pub fn wopi_id(&self) -> Option<&str> {
        match self.kind {
            LockKind::Wopi => self.token.strip_prefix("wopi:"),
            LockKind::Dav => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LockError {
    /// Another lock is in the way; its root href.
    #[error("locked")]
    Locked(String),
    /// UNLOCK / refresh with a token that is not a lock on this resource.
    #[error("no such lock here")]
    NoSuchLock,
    /// The holder, or the server, has [`MAX_LOCKS_PER_HOLDER`] / [`MAX_LOCKS`] locks already.
    #[error("too many locks")]
    TooMany,
}

#[derive(Default)]
pub struct LockTable {
    locks: Mutex<HashMap<String, Lock>>,
}

fn new_token() -> String {
    let mut b: [u8; 16] = rand::random();
    b[6] = (b[6] & 0x0f) | 0x40; // version 4
    b[8] = (b[8] & 0x3f) | 0x80; // variant
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!(
        "urn:uuid:{}-{}-{}-{}-{}",
        &h[0..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..32]
    )
}

impl LockTable {
    pub fn new() -> LockTable {
        LockTable::default()
    }

    fn live(&self) -> std::sync::MutexGuard<'_, HashMap<String, Lock>> {
        let mut m = self.locks.lock().unwrap();
        let now = Instant::now();
        m.retain(|_, l| l.expires > now);
        m
    }

    /// Grant a new lock on `key` (`depth_infinite`: also everything below it).
    pub fn lock(
        &self,
        key: LockKey,
        href: String,
        info: &LockInfo,
        depth_infinite: bool,
        holder: Holder,
        timeout: Duration,
    ) -> Result<Lock, LockError> {
        let mut m = self.live();
        // a conflicting lock: one covering this key, or (for an infinite lock) one below it,
        // unless both are shared
        let conflict = m.values().find(|l| {
            (l.covers(&key) || (depth_infinite && key.contains(&l.key)))
                && (l.scope == Scope::Exclusive || info.scope == Scope::Exclusive)
        });
        if let Some(l) = conflict {
            return Err(LockError::Locked(l.href.clone()));
        }
        let dav = m.values().filter(|l| l.kind == LockKind::Dav);
        let (all, mine) = dav.fold((0, 0), |(a, n), l| {
            (a + 1, n + usize::from(l.holder.same(&holder)))
        });
        if all >= MAX_LOCKS || mine >= MAX_LOCKS_PER_HOLDER {
            return Err(LockError::TooMany);
        }
        let l = Lock {
            token: new_token(),
            key,
            href,
            depth_infinite,
            scope: info.scope,
            owner: info.owner.clone(),
            owner_is_href: info.owner_is_href,
            holder,
            kind: LockKind::Dav,
            expires: Instant::now() + timeout.min(MAX_TIMEOUT),
        };
        m.insert(l.token.clone(), l.clone());
        Ok(l)
    }

    /// Refresh (a LOCK without a body): one of `tokens` must be a lock covering `key`.
    pub fn refresh(
        &self,
        key: &LockKey,
        tokens: &[String],
        timeout: Duration,
    ) -> Result<Lock, LockError> {
        let mut m = self.live();
        let t = tokens
            .iter()
            .find(|t| {
                m.get(*t)
                    .is_some_and(|l| l.kind == LockKind::Dav && l.covers(key))
            })
            .ok_or(LockError::NoSuchLock)?;
        let l = m.get_mut(t).ok_or(LockError::NoSuchLock)?;
        l.expires = Instant::now() + timeout.min(MAX_TIMEOUT);
        Ok(l.clone())
    }

    pub fn unlock(&self, key: &LockKey, token: &str) -> Result<(), LockError> {
        let mut m = self.live();
        match m.get(token) {
            Some(l) if l.kind == LockKind::Dav && l.covers(key) => {
                m.remove(token);
                Ok(())
            }
            _ => Err(LockError::NoSuchLock),
        }
    }

    /// May `holder` write `key`? `recursive`: the operation also changes everything below `key`
    /// (DELETE or MOVE of a folder), so locks below it count too.
    pub fn check(
        &self,
        key: &LockKey,
        recursive: bool,
        holder: &Holder,
        submitted: &[String],
    ) -> Result<(), LockError> {
        let m = self.live();
        let covers = |l: &&Lock| l.covers(key) || (recursive && key.contains(&l.key));
        for l in m.values().filter(covers) {
            // Its own DAV locks do not block it, and a submitted token satisfies a lock.
            if l.kind == LockKind::Dav && l.holder.same(holder) {
                continue;
            }
            if submitted.contains(&l.token) {
                continue;
            }
            // Shared locks are for several principals to hold at once: someone else's shared
            // lock is satisfied by a shared lock of this holder's (or a submitted one) on
            // *that lock's* resource (its key, or an ancestor covering it). Per lock, not per request: on a recursive DELETE or
            // MOVE, a token for `d/a` must not also satisfy another holder's lock on `d/b`.
            if l.kind == LockKind::Dav && l.scope == Scope::Shared {
                let joined = m.values().any(|s| {
                    s.kind == LockKind::Dav
                        && s.scope == Scope::Shared
                        && s.covers(&l.key)
                        // its own lock counts unsubmitted, as for exclusive locks above
                        && (submitted.contains(&s.token) || s.holder.same(holder))
                });
                if joined {
                    continue;
                }
            }
            return Err(LockError::Locked(l.href.clone()));
        }
        Ok(())
    }

    /// Did the client submit a token of a lock covering `key`? (A lock-aware client.)
    pub fn submitted_for(&self, key: &LockKey, submitted: &[String]) -> bool {
        let m = self.live();
        submitted
            .iter()
            .any(|t| m.get(t).is_some_and(|l| l.covers(key)))
    }

    /// WebDAV locks applying to `key`, for `lockdiscovery`. WOPI locks are left out: their
    /// token is the editor's secret (a DAV client meets them as 423 on writing).
    pub fn on(&self, key: &LockKey) -> Vec<Lock> {
        self.live()
            .values()
            .filter(|l| l.kind == LockKind::Dav && l.covers(key))
            .cloned()
            .collect()
    }

    // ------------------------------------------------------------------ WOPI (MS-WOPI 3.3.5)

    /// The WOPI lock on exactly this file, if any.
    fn wopi_on<'a>(m: &'a HashMap<String, Lock>, key: &LockKey) -> Option<&'a Lock> {
        m.values()
            .find(|l| l.kind == LockKind::Wopi && l.key == *key)
    }

    /// `X-WOPI-Lock` for a refusal: the WOPI lock id on the file, or empty.
    fn current(m: &HashMap<String, Lock>, key: &LockKey) -> WopiConflict {
        WopiConflict {
            current: Self::wopi_on(m, key)
                .and_then(Lock::wopi_id)
                .unwrap_or_default()
                .to_owned(),
        }
    }

    /// GetLock: the WOPI lock id on the file, empty if none.
    pub fn wopi_get(&self, key: &LockKey) -> String {
        Self::current(&self.live(), key).current
    }

    /// Lock, or UnlockAndRelock when `old` is given. Locking again with the lock id already on
    /// the file refreshes it. Any other lock covering the file (WOPI or WebDAV) is a conflict.
    pub fn wopi_lock(
        &self,
        key: &LockKey,
        href: &str,
        id: &str,
        old: Option<&str>,
        holder: Holder,
    ) -> Result<(), WopiConflict> {
        let mut m = self.live();
        let want = old.unwrap_or(id);
        if let Some(l) = Self::wopi_on(&m, key) {
            if l.wopi_id() != Some(want) {
                return Err(Self::current(&m, key));
            }
            let t = l.token.clone();
            let mut l = m.remove(&t).expect("found above");
            l.token = wopi_token(id);
            l.expires = Instant::now() + WOPI_LOCK_TTL;
            m.insert(l.token.clone(), l);
            return Ok(());
        }
        if old.is_some() || m.values().any(|l| l.covers(key)) {
            return Err(Self::current(&m, key));
        }
        let l = Lock::wopi(key, href, id, holder);
        m.insert(l.token.clone(), l);
        Ok(())
    }

    /// RefreshLock: the file must carry this WOPI lock.
    pub fn wopi_refresh(&self, key: &LockKey, id: &str) -> Result<(), WopiConflict> {
        let mut m = self.live();
        match m.get_mut(&wopi_token(id)) {
            Some(l) if l.key == *key => {
                l.expires = Instant::now() + WOPI_LOCK_TTL;
                Ok(())
            }
            _ => Err(Self::current(&m, key)),
        }
    }

    /// Unlock: the file must carry this WOPI lock.
    pub fn wopi_unlock(&self, key: &LockKey, id: &str) -> Result<(), WopiConflict> {
        let mut m = self.live();
        match m.get(&wopi_token(id)) {
            Some(l) if l.key == *key => {
                m.remove(&wopi_token(id));
                Ok(())
            }
            _ => Err(Self::current(&m, key)),
        }
    }

    /// May an editor save (PutFile) this file? With `id` (`X-WOPI-Lock`): the file must carry
    /// that WOPI lock — or no lock at all, in which case it is taken again: locks live in
    /// memory and a restart (sessions survive it) must not make the open document unsavable.
    /// Without `id`: no WOPI lock may be on the file. WebDAV locks of others block either way.
    pub fn wopi_may_write(
        &self,
        key: &LockKey,
        href: &str,
        id: Option<&str>,
        holder: Holder,
    ) -> Result<(), WopiConflict> {
        let mut m = self.live();
        let wopi = Self::wopi_on(&m, key).map(|l| l.token.clone());
        match (id, wopi) {
            (Some(id), Some(t)) if t == wopi_token(id) => return Ok(()),
            (_, Some(_)) => return Err(Self::current(&m, key)),
            (None, None) | (Some(_), None) => {}
        }
        let dav_block = m
            .values()
            .any(|l| l.kind == LockKind::Dav && l.covers(key) && !l.holder.same(&holder));
        if dav_block {
            return Err(Self::current(&m, key));
        }
        if let Some(id) = id {
            let l = Lock::wopi(key, href, id, holder);
            m.insert(l.token.clone(), l);
        }
        Ok(())
    }

    /// The resource (and everything below it) is gone or moved away: its locks go too
    /// (RFC 4918 §7.2: locks do not move with the resource).
    pub fn forget_under(&self, key: &LockKey) {
        self.live().retain(|_, l| !key.contains(&l.key));
    }

    pub fn is_empty(&self) -> bool {
        self.live().is_empty()
    }
}

/// The lock tokens in an `If:` header: every `<…>` inside a parenthesised list, except those
/// negated with `Not`. (Resource tags, the `<…>` outside parentheses, and ETags in `[…]` are
/// skipped; we do not evaluate the conditions, only collect the tokens the client holds.)
pub fn if_tokens(h: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth = 0u32;
    let mut negate = false;
    let mut rest = h;
    while let Some(c) = rest.chars().next() {
        match c {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            '[' => {
                rest = rest.find(']').map_or("", |i| &rest[i + 1..]);
                negate = false; // "Not [etag]" applies to the ETag, not to the next token
                continue;
            }
            '<' => {
                let end = rest.find('>').unwrap_or(rest.len());
                if depth > 0 && !negate {
                    out.push(rest[1..end].trim().to_owned());
                }
                negate = false;
                rest = rest.get(end + 1..).unwrap_or("");
                continue;
            }
            'N' | 'n' if rest.len() >= 3 && rest[..3].eq_ignore_ascii_case("not") => {
                negate = true;
                rest = &rest[3..];
                continue;
            }
            _ => {}
        }
        rest = &rest[c.len_utf8()..];
    }
    out
}

/// `Timeout: Second-600, Infinite`: the first value we understand, capped at [`MAX_TIMEOUT`].
pub fn timeout(h: Option<&str>) -> Duration {
    for part in h.unwrap_or("").split(',') {
        let p = part.trim();
        if p.eq_ignore_ascii_case("infinite") {
            return MAX_TIMEOUT;
        }
        if let Some(n) = p
            .get(..7)
            .filter(|s| s.eq_ignore_ascii_case("second-"))
            .and_then(|_| p[7..].parse::<u64>().ok())
        {
            return Duration::from_secs(n.max(1)).min(MAX_TIMEOUT);
        }
    }
    MAX_TIMEOUT
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Depth {
    Zero,
    One,
    Infinity,
}

/// The `Depth` header; `None` if present but invalid.
pub fn depth(h: Option<&str>, default: Depth) -> Option<Depth> {
    match h.map(|s| s.trim().to_ascii_lowercase()) {
        None => Some(default),
        Some(s) => match s.as_str() {
            "0" => Some(Depth::Zero),
            "1" => Some(Depth::One),
            "infinity" => Some(Depth::Infinity),
            _ => None,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(rel: &str) -> LockKey {
        LockKey {
            root: "/v".into(),
            rel: rel.into(),
        }
    }
    fn who(u: Option<&str>, ip: u8) -> Holder {
        Holder {
            user: u.map(Into::into),
            ip: IpAddr::from([10, 0, 0, ip]),
        }
    }
    fn info(scope: Scope) -> LockInfo {
        LockInfo {
            scope,
            owner: Some("me".into()),
            owner_is_href: false,
        }
    }

    /// MS-WOPI lock rules, and how WOPI and WebDAV locks meet in the one table.
    #[test]
    fn wopi_locks() {
        let t = LockTable::new();
        let ed = who(Some("alice"), 9);
        let f = key("d/doc.docx");
        assert_eq!(t.wopi_get(&f), "");
        t.wopi_lock(&f, "/d/doc.docx", "L1", None, ed.clone())
            .unwrap();
        assert_eq!(t.wopi_get(&f), "L1");
        // same id again = refresh; another id = conflict naming the current one
        t.wopi_lock(&f, "/d/doc.docx", "L1", None, ed.clone())
            .unwrap();
        let e = t
            .wopi_lock(&f, "/d/doc.docx", "L2", None, ed.clone())
            .unwrap_err();
        assert_eq!(e.current, "L1");
        // UnlockAndRelock: old must match
        assert_eq!(
            t.wopi_lock(&f, "/d/doc.docx", "L3", Some("nope"), ed.clone())
                .unwrap_err()
                .current,
            "L1"
        );
        t.wopi_lock(&f, "/d/doc.docx", "L2", Some("L1"), ed.clone())
            .unwrap();
        assert_eq!(t.wopi_get(&f), "L2");
        assert!(t.wopi_refresh(&f, "L1").is_err());
        t.wopi_refresh(&f, "L2").unwrap();

        // the same account's WebDAV client is blocked too, and cannot see or remove the lock
        let dav_alice = who(Some("alice"), 1);
        assert!(t.check(&f, false, &dav_alice, &[]).is_err());
        assert!(
            t.check(&key("d"), true, &dav_alice, &[]).is_err(),
            "deleting the folder"
        );
        assert!(t.on(&f).is_empty());
        assert!(t.unlock(&f, "wopi:L2").is_err());
        assert!(
            t.lock(
                f.clone(),
                "/d/doc.docx".into(),
                &info(Scope::Shared),
                false,
                dav_alice.clone(),
                MAX_TIMEOUT
            )
            .is_err()
        );

        // saving: the right id passes, a wrong or missing one does not
        t.wopi_may_write(&f, "/d/doc.docx", Some("L2"), ed.clone())
            .unwrap();
        assert_eq!(
            t.wopi_may_write(&f, "/d/doc.docx", Some("X"), ed.clone())
                .unwrap_err()
                .current,
            "L2"
        );
        assert!(
            t.wopi_may_write(&f, "/d/doc.docx", None, ed.clone())
                .is_err()
        );
        assert!(t.wopi_unlock(&f, "X").is_err());
        t.wopi_unlock(&f, "L2").unwrap();
        assert_eq!(t.wopi_get(&f), "");
        assert!(t.check(&f, false, &dav_alice, &[]).is_ok());

        // after a restart the lock is gone: a save with its id takes it again
        t.wopi_may_write(&f, "/d/doc.docx", Some("L9"), ed.clone())
            .unwrap();
        assert_eq!(t.wopi_get(&f), "L9");
        t.wopi_unlock(&f, "L9").unwrap();

        // a WebDAV lock of someone else blocks the editor; the editor's own account's does not
        let bob = who(Some("bob"), 2);
        let l = t
            .lock(
                f.clone(),
                "/d/doc.docx".into(),
                &info(Scope::Exclusive),
                false,
                bob,
                MAX_TIMEOUT,
            )
            .unwrap();
        assert_eq!(
            t.wopi_lock(&f, "/d/doc.docx", "L1", None, ed.clone())
                .unwrap_err()
                .current,
            ""
        );
        assert!(
            t.wopi_may_write(&f, "/d/doc.docx", None, ed.clone())
                .is_err()
        );
        t.unlock(&f, &l.token).unwrap();
        let mine = t
            .lock(
                f.clone(),
                "/d/doc.docx".into(),
                &info(Scope::Exclusive),
                false,
                dav_alice,
                MAX_TIMEOUT,
            )
            .unwrap();
        t.wopi_may_write(&f, "/d/doc.docx", None, ed).unwrap();
        assert!(!mine.token.is_empty());
    }

    /// Shared locks coexist, and each is satisfied only by a submitted shared lock on its own
    /// resource: on a recursive operation, a token for `d/a` does not unlock carol's `d/b`.
    #[test]
    fn shared_locks_are_satisfied_per_resource() {
        let t = LockTable::new();
        let (alice, bob, carol) = (
            who(Some("alice"), 1),
            who(Some("bob"), 2),
            who(Some("carol"), 3),
        );
        let lk = |rel: &str, h: &Holder| {
            t.lock(
                key(rel),
                format!("/{rel}"),
                &info(Scope::Shared),
                false,
                h.clone(),
                MAX_TIMEOUT,
            )
            .unwrap()
        };
        lk("d/a", &alice);
        let bob_a = lk("d/a", &bob); // a second shared lock on the same file is allowed
        lk("d/b", &carol);
        // bob writes d/a with his own shared token, not without one
        t.check(&key("d/a"), false, &bob, std::slice::from_ref(&bob_a.token))
            .unwrap();
        assert!(
            t.check(&key("d/a"), false, &bob, &[]).is_ok(),
            "his own lock"
        );
        assert!(
            t.check(&key("d/a"), false, &who(Some("eve"), 4), &[])
                .is_err()
        );
        // deleting the folder: bob's d/a token says nothing about carol's d/b
        assert_eq!(
            t.check(&key("d"), true, &bob, std::slice::from_ref(&bob_a.token)),
            Err(LockError::Locked("/d/b".into()))
        );
    }

    #[test]
    fn exclusive_locks_block_others_not_the_holder() {
        let t = LockTable::new();
        let alice = who(Some("alice"), 1);
        let l = t
            .lock(
                key("d/f.txt"),
                "/d/f.txt".into(),
                &info(Scope::Exclusive),
                false,
                alice.clone(),
                MAX_TIMEOUT,
            )
            .unwrap();
        assert!(l.token.starts_with("urn:uuid:") && l.token.len() == 45);
        // the holder writes without the token (some clients forget it)
        t.check(&key("d/f.txt"), false, &alice, &[]).unwrap();
        // alice from another address is still alice
        t.check(&key("d/f.txt"), false, &who(Some("alice"), 9), &[])
            .unwrap();
        // bob is blocked, unless he presents the token
        let bob = who(Some("bob"), 2);
        assert_eq!(
            t.check(&key("d/f.txt"), false, &bob, &[]),
            Err(LockError::Locked("/d/f.txt".into()))
        );
        t.check(&key("d/f.txt"), false, &bob, std::slice::from_ref(&l.token))
            .unwrap();
        // a sibling is not locked; deleting the parent folder is
        t.check(&key("d/g.txt"), false, &bob, &[]).unwrap();
        assert!(t.check(&key("d"), true, &bob, &[]).is_err());
        assert!(
            t.check(&key("d"), false, &bob, &[]).is_ok(),
            "a depth-0 lock does not lock the parent"
        );
        // anonymous holders are told apart by address
        let a1 = who(None, 1);
        t.lock(
            key("x"),
            "/x".into(),
            &info(Scope::Exclusive),
            false,
            a1.clone(),
            MAX_TIMEOUT,
        )
        .unwrap();
        t.check(&key("x"), false, &a1, &[]).unwrap();
        assert!(t.check(&key("x"), false, &who(None, 3), &[]).is_err());
    }

    #[test]
    fn conflicts_refresh_unlock_and_moves() {
        let t = LockTable::new();
        let a = who(Some("a"), 1);
        let l = t
            .lock(
                key("dir"),
                "/dir/".into(),
                &info(Scope::Exclusive),
                true,
                a.clone(),
                Duration::from_secs(60),
            )
            .unwrap();
        // infinite lock covers children; a second lock below it conflicts, even for the holder
        assert!(
            t.check(&key("dir/sub/f"), false, &who(Some("b"), 2), &[])
                .is_err()
        );
        assert!(
            t.lock(
                key("dir/f"),
                "/dir/f".into(),
                &info(Scope::Exclusive),
                false,
                a.clone(),
                MAX_TIMEOUT
            )
            .is_err()
        );
        // shared + shared is fine elsewhere
        t.lock(
            key("s"),
            "/s".into(),
            &info(Scope::Shared),
            false,
            a.clone(),
            MAX_TIMEOUT,
        )
        .unwrap();
        t.lock(
            key("s"),
            "/s".into(),
            &info(Scope::Shared),
            false,
            who(Some("b"), 2),
            MAX_TIMEOUT,
        )
        .unwrap();
        assert!(
            t.lock(
                key("s"),
                "/s".into(),
                &info(Scope::Exclusive),
                false,
                a.clone(),
                MAX_TIMEOUT
            )
            .is_err()
        );
        // an infinite lock above existing locks conflicts
        assert!(
            t.lock(
                key(""),
                "/".into(),
                &info(Scope::Exclusive),
                true,
                a.clone(),
                MAX_TIMEOUT
            )
            .is_err()
        );

        let r = t
            .refresh(
                &key("dir/sub"),
                std::slice::from_ref(&l.token),
                Duration::from_secs(9999),
            )
            .unwrap();
        assert!(r.remaining() > Duration::from_secs(3500) && r.remaining() <= MAX_TIMEOUT);
        assert_eq!(
            t.refresh(&key("other"), std::slice::from_ref(&l.token), MAX_TIMEOUT)
                .unwrap_err(),
            LockError::NoSuchLock
        );
        assert!(t.submitted_for(&key("dir/x"), std::slice::from_ref(&l.token)));
        assert_eq!(t.on(&key("dir/x")).len(), 1);

        assert_eq!(
            t.unlock(&key("elsewhere"), &l.token),
            Err(LockError::NoSuchLock)
        );
        t.unlock(&key("dir"), &l.token).unwrap();
        assert!(t.on(&key("dir/x")).is_empty());

        t.forget_under(&key(""));
        assert!(t.is_empty());
    }

    #[test]
    fn lock_count_is_capped_per_holder() {
        let t = LockTable::new();
        let (a, b) = (who(Some("alice"), 1), who(None, 2));
        let lock = |n: usize, h: &Holder| {
            t.lock(
                key(&format!("f{n}")),
                format!("/f{n}"),
                &info(Scope::Shared),
                false,
                h.clone(),
                MAX_TIMEOUT,
            )
        };
        for n in 0..MAX_LOCKS_PER_HOLDER {
            lock(n, &a).unwrap();
        }
        assert_eq!(lock(9999, &a).unwrap_err(), LockError::TooMany);
        // alice from another IP is still alice; an anonymous client is counted by its IP
        assert_eq!(
            lock(9999, &who(Some("alice"), 7)).unwrap_err(),
            LockError::TooMany
        );
        lock(0, &b).unwrap();
    }

    #[test]
    fn expired_locks_vanish() {
        let t = LockTable::new();
        let l = t
            .lock(
                key("f"),
                "/f".into(),
                &info(Scope::Exclusive),
                false,
                who(None, 1),
                Duration::from_millis(1),
            )
            .unwrap();
        std::thread::sleep(Duration::from_millis(5));
        assert!(t.check(&key("f"), false, &who(None, 2), &[]).is_ok());
        assert!(!t.submitted_for(&key("f"), &[l.token]));
    }

    #[test]
    fn if_header_tokens() {
        assert_eq!(
            if_tokens("(<urn:uuid:a-b> [\"etag\"]) (Not <urn:uuid:c>)"),
            vec!["urn:uuid:a-b"]
        );
        assert_eq!(
            if_tokens("<http://h/x/y> (<opaquelocktoken:z>) <http://h/q> ([\"e\"] <urn:uuid:w>)"),
            vec!["opaquelocktoken:z", "urn:uuid:w"]
        );
        assert!(if_tokens("<urn:uuid:outside>").is_empty());
        assert!(if_tokens("(<unterminated").len() <= 1);
    }

    #[test]
    fn timeout_and_depth_headers() {
        assert_eq!(timeout(Some("Second-600")), Duration::from_secs(600));
        assert_eq!(timeout(Some("Infinite, Second-4100000000")), MAX_TIMEOUT);
        assert_eq!(timeout(Some("Second-99999")), MAX_TIMEOUT);
        assert_eq!(timeout(Some("junk")), MAX_TIMEOUT);
        assert_eq!(timeout(None), MAX_TIMEOUT);
        assert_eq!(depth(None, Depth::Infinity), Some(Depth::Infinity));
        assert_eq!(depth(Some(" 1 "), Depth::Zero), Some(Depth::One));
        assert_eq!(depth(Some("2"), Depth::Zero), None);
    }
}
